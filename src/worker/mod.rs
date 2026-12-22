use crate::config::Config;
use crate::worker::mega_client::{MegaClient, Node};
use crate::{MegaFile, WorkerHandle};
use log::error;
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::fs::{create_dir_all, metadata, remove_file, rename, try_exists};
use tokio::sync::mpsc::Sender;
use tokio::sync::{Mutex, RwLock, watch};
use tokio::time::{Instant, sleep};
use tokio::{select, spawn};
use tokio_util::sync::CancellationToken;

mod file_mac;
pub(crate) mod mega_client;
mod pool;
pub(crate) use pool::WorkerPool;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PauseState {
    Running,
    PauseRequested,
    Paused,
}

#[derive(Debug, Clone)]
pub(crate) struct Download {
    pub(crate) node: Node,
    pub(crate) file_path: PathBuf,
    pub(crate) file_name: String,
    pub(crate) downloaded: Arc<AtomicUsize>,
    start: Arc<RwLock<Option<Instant>>>,
    pub(crate) stop: CancellationToken,
    pause_state: Arc<watch::Sender<PauseState>>,
    retries: Arc<AtomicU32>,
    requests: Arc<AtomicUsize>,
    last_failure: Arc<Mutex<Option<FailedAttempt>>>,
    restarted: Arc<AtomicBool>,
}

/// When and why the latest attempt failed.
#[derive(Debug, Clone)]
struct FailedAttempt {
    at: Instant,
    reason: String,
}

/// How a download ended. Every accepted download ends exactly once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TransferOutcome {
    Completed,
    Cancelled,
    /// Every allowed attempt failed. Holds the reason for the last one.
    Failed(String),
    /// The data does not match MEGA's checksum. Holds the path it was saved to.
    Unverified(PathBuf),
}

impl Download {
    pub(crate) fn new(file: &MegaFile) -> Self {
        Self::for_path(
            file.node.clone(),
            file.file_path.clone(),
            file.file_name.clone(),
        )
    }

    /// Creates a new download of the same file to the same path, with all
    /// retries available again.
    #[cfg(feature = "gui")]
    pub(crate) fn retry(&self) -> Self {
        Self::for_path(
            self.node.clone(),
            self.file_path.clone(),
            self.file_name.clone(),
        )
    }

    fn for_path(node: Node, file_path: PathBuf, file_name: String) -> Self {
        let (pause_state, _) = watch::channel(PauseState::Running);
        Self {
            node,
            file_path,
            file_name,
            downloaded: Default::default(),
            start: Default::default(),
            stop: Default::default(),
            pause_state: Arc::new(pause_state),
            retries: Default::default(),
            requests: Default::default(),
            last_failure: Default::default(),
            restarted: Default::default(),
        }
    }

    pub(crate) async fn restore(file: &MegaFile) -> io::Result<Option<Self>> {
        let download = Self::new(file);
        download.pause();

        if try_exists(download.final_path()).await? {
            return Ok(None);
        }

        let completed = match metadata(download.partial_path()).await {
            Ok(metadata) if metadata.is_file() => metadata.len(),
            Ok(_) => 0,
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        download.set_downloaded(completed);

        Ok(Some(download))
    }

    fn destination_path(&self) -> PathBuf {
        Path::new("downloads").join(&self.file_path)
    }

    fn partial_path(&self) -> PathBuf {
        self.destination_path()
            .join(format!("{}.partial", self.file_name))
    }

    pub(crate) fn final_path(&self) -> PathBuf {
        self.destination_path().join(&self.file_name)
    }

    fn unverified_path(&self) -> PathBuf {
        self.destination_path()
            .join(format!("{}.unverified", self.file_name))
    }

    pub(crate) fn set_downloaded(&self, completed: u64) {
        let completed = usize::try_from(completed.min(self.node.size)).unwrap_or(usize::MAX);
        self.downloaded.store(completed, Ordering::Relaxed);
    }
}

impl Download {
    pub(crate) async fn start(&self) {
        self.start.write().await.replace(Instant::now());
    }

    pub(crate) async fn record_failure(&self, reason: String) {
        self.retries.fetch_add(1, Ordering::Relaxed);
        self.last_failure.lock().await.replace(FailedAttempt {
            at: Instant::now(),
            reason,
        });
    }

    #[cfg(feature = "gui")]
    pub(crate) fn progress(&self) -> f32 {
        if self.node.size == 0 {
            return 0.0;
        }
        (self.downloaded.load(Ordering::Relaxed) as f32 / self.node.size as f32).clamp(0.0, 1.0)
    }

    #[cfg(feature = "gui")]
    pub(crate) fn speed(&self) -> f32 {
        if self.is_paused() {
            return 0_f32;
        }

        if let Some(start) = self.start.blocking_read().as_ref() {
            let elapsed = start.elapsed().as_secs_f32();
            if elapsed <= 0.0 {
                return 0_f32;
            }
            (self.downloaded.load(Ordering::Relaxed) as f32 / elapsed) / 1_048_576.0
        } else {
            0_f32
        }
    }

    pub(crate) fn cancel(&self) {
        self.stop.cancel();
    }

    /// Allows one automatic download from the start after a checksum mismatch,
    /// so a file that never matches cannot use up the user's bandwidth.
    fn claim_restart(&self) -> bool {
        !self.restarted.swap(true, Ordering::Relaxed)
    }

    /// Counts an HTTP request made on behalf of this download.
    pub(crate) fn record_request(&self) {
        self.requests.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(feature = "gui")]
    pub(crate) fn request_count(&self) -> usize {
        self.requests.load(Ordering::Relaxed)
    }

    pub(crate) fn pause(&self) {
        let _ = self.pause_state.send_if_modified(|state| {
            if *state == PauseState::Running {
                *state = PauseState::PauseRequested;
                return true;
            }
            false
        });
    }

    pub(crate) fn resume(&self) {
        let _ = self.pause_state.send_replace(PauseState::Running);
    }

    pub(crate) fn is_paused(&self) -> bool {
        matches!(
            self.pause_state(),
            PauseState::PauseRequested | PauseState::Paused
        )
    }

    pub(crate) fn pause_receiver(&self) -> watch::Receiver<PauseState> {
        self.pause_state.subscribe()
    }

    pub(crate) fn pause_state(&self) -> PauseState {
        *self.pause_state.borrow()
    }

    pub(crate) fn mark_paused_if_requested(&self) -> bool {
        let _ = self.pause_state.send_if_modified(|state| {
            if *state == PauseState::PauseRequested {
                *state = PauseState::Paused;
                return true;
            }
            false
        });

        matches!(
            self.pause_state(),
            PauseState::PauseRequested | PauseState::Paused
        )
    }
}

#[derive(Debug, Clone)]
pub(crate) enum RunnerMessage {
    /// notifies UI that this download has become active
    Active {
        session_id: u64,
        download: Box<Download>,
    },
    /// notifies the UI that this download is finished
    Inactive {
        session_id: u64,
        handle: String,
        outcome: TransferOutcome,
    },
    /// notifies the UI when non-critical errors bubble up
    Error {
        session_id: u64,
        error: String,
    },
    OutOfBandwidth {
        session_id: u64,
        error: String,
    },
    /// may be emitted during shutdown
    Finished,
}

pub(crate) type RunnerChannel = (Sender<RunnerMessage>, u64);

pub(crate) enum RetryDecision {
    Wait,
    TryNow,
    GiveUp,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct OutOfBandwidthError;

impl fmt::Display for OutOfBandwidthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MEGA is out of bandwidth. Downloads have been paused until the daily transfer limit resets.")
    }
}

impl Error for OutOfBandwidthError {}

/// The complete partial file does not match the checksum in its key.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChecksumMismatchError;

impl fmt::Display for ChecksumMismatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The downloaded data does not match MEGA's checksum.")
    }
}

impl Error for ChecksumMismatchError {}

pub(crate) trait DownloadDriver: Send + Sync + Clone + 'static {
    fn download_file(
        &self,
        download: &Download,
        dest_path: &Path,
    ) -> impl Future<Output = anyhow::Result<bool>> + Send;
}

impl DownloadDriver for MegaClient {
    fn download_file(
        &self,
        download: &Download,
        dest_path: &Path,
    ) -> impl Future<Output = anyhow::Result<bool>> + Send {
        MegaClient::download_file(self, download, dest_path)
    }
}

/// spawns worker tasks
pub(crate) fn spawn_workers<D: DownloadDriver>(
    pool: Arc<WorkerPool<D>>,
    receiver: kanal::AsyncReceiver<Download>,
    download_sender: kanal::AsyncSender<Download>,
    runner: RunnerChannel,
    cancellation_token: CancellationToken,
    workers: usize,
) -> Vec<WorkerHandle> {
    (0..workers)
        .map(|_| {
            spawn(worker(
                pool.clone(),
                receiver.clone(),
                download_sender.clone(),
                runner.clone(),
                cancellation_token.clone(),
            ))
        })
        .collect()
}

/// Creates the folder for a download. Returns true when its final file is
/// already there.
async fn prepare_destination(download: &Download) -> io::Result<bool> {
    create_dir_all(download.destination_path()).await?;
    try_exists(download.final_path()).await
}

/// Reports the one result every accepted download ends with.
async fn report_outcome(
    (message_sender, session_id): &RunnerChannel,
    download: Download,
    outcome: TransferOutcome,
) -> anyhow::Result<()> {
    message_sender
        .send(RunnerMessage::Inactive {
            session_id: *session_id,
            handle: download.node.handle,
            outcome,
        })
        .await?;
    Ok(())
}

/// Reports a failed attempt and puts the download back in the queue, where the
/// retry policy decides what happens to it.
async fn report_failed_attempt(
    (message_sender, session_id): &RunnerChannel,
    download_sender: &kanal::AsyncSender<Download>,
    download: Download,
    error: &anyhow::Error,
) -> anyhow::Result<()> {
    error!("Error downloading file: {error:?}");
    // The alternate format includes the underlying cause.
    let reason = format!("{error:#}");
    download.record_failure(reason.clone()).await;
    message_sender
        .send(RunnerMessage::Error {
            session_id: *session_id,
            error: reason,
        })
        .await?;
    download_sender.send(download).await?;
    Ok(())
}

/// Removes the copy an earlier attempt left behind once a verified file replaces it.
async fn remove_unverified_copy(download: &Download) {
    let path = download.unverified_path();
    if let Err(error) = remove_file(&path).await
        && error.kind() != io::ErrorKind::NotFound
    {
        error!("Error removing {path:?}: {error:?}");
    }
}

/// Waits until a paused download is resumed or cancelled.
async fn wait_while_paused(download: &Download) {
    let mut pause_receiver = download.pause_receiver();
    while *pause_receiver.borrow_and_update() != PauseState::Running {
        select! {
            _ = download.stop.cancelled() => return,
            result = pause_receiver.changed() => {
                if result.is_err() {
                    return;
                }
            }
        }
    }
}

/// downloads one file at a time from the channel
/// may be canceled at any time by the token
async fn worker<D: DownloadDriver>(
    pool: Arc<WorkerPool<D>>,
    receiver: kanal::AsyncReceiver<Download>,
    download_sender: kanal::AsyncSender<Download>,
    runner: RunnerChannel,
    cancellation_token: CancellationToken,
) -> anyhow::Result<()> {
    // Errors returned with `?` below only come from closed channels, which
    // means the session is gone. Anything that goes wrong with one download is
    // reported for that download so the session can still finish.
    loop {
        select! {
            _ = cancellation_token.cancelled() => break,
            Ok(download) = receiver.recv() => {
                if download.stop.is_cancelled() {
                    report_outcome(&runner, download, TransferOutcome::Cancelled).await?;
                    continue;
                }

                if download.mark_paused_if_requested() {
                    select! {
                        _ = cancellation_token.cancelled() => break,
                        _ = download.stop.cancelled() => (),
                        _ = sleep(Duration::from_millis(10)) => (),
                    }
                    download_sender.send(download).await?;
                    continue;
                }

                let last_failure = download.last_failure.lock().await.clone();
                let retry_policy = if let Some(failure) = last_failure {
                    let config = pool.config();
                    let retries = download.retries.load(Ordering::Relaxed);
                    match retry_decision(failure.at.elapsed(), retries, &config) {
                        RetryDecision::Wait => {
                             // avoid hammering workers with the same task
                            if download_sender.len() < config.max_workers_bounded() {
                                sleep(Duration::from_millis(10)).await;
                            }
                            // requeue download
                            download_sender.send(download).await?;
                            continue;
                        }
                        RetryDecision::TryNow => Some(config),
                        RetryDecision::GiveUp => {
                            // report the error to the UI
                            let (message_sender, session_id) = &runner;
                            message_sender
                                .send(RunnerMessage::Error {
                                    session_id: *session_id,
                                    error: format!(
                                        "Max retries reached for {}",
                                        download.node.name
                                    ),
                                })
                                .await?;
                            let outcome = TransferOutcome::Failed(failure.reason);
                            report_outcome(&runner, download, outcome).await?;
                            continue;
                        }
                    }
                } else {
                    None
                };

                match prepare_destination(&download).await {
                    Ok(false) => (),
                    // this download is already complete
                    Ok(true) => {
                        report_outcome(&runner, download, TransferOutcome::Completed).await?;
                        continue;
                    }
                    Err(error) => {
                        let error = anyhow::Error::new(error).context(format!(
                            "Cannot save to {}",
                            download.destination_path().display()
                        ));
                        report_failed_attempt(&runner, &download_sender, download, &error).await?;
                        continue;
                    }
                }

                let (client, _permit) = select! {
                    _ = cancellation_token.cancelled() => break,
                    _ = download.stop.cancelled() => {
                        report_outcome(&runner, download, TransferOutcome::Cancelled).await?;
                        continue;
                    }
                    admitted = pool.acquire(download.node.size) => admitted,
                };

                // Apply may have changed retry eligibility while capacity was full.
                if retry_policy.is_some_and(|old| !Arc::ptr_eq(&old, &pool.config())) {
                    download_sender.send(download).await?;
                    continue;
                }

                // mark the download as started
                download.start().await;
                // alert the UI of the change
                let (message_sender, session_id) = &runner;
                message_sender
                    .send(RunnerMessage::Active {
                        session_id: *session_id,
                        download: Box::new(download.clone()),
                    })
                    .await?;

                let partial_path = download.partial_path();
                let result = select! {
                    // abort entire worker when canceled
                    _ = cancellation_token.cancelled() => break,
                    // abort download when individually stopped
                    _ = download.stop.cancelled() => {
                        report_outcome(&runner, download, TransferOutcome::Cancelled).await?;
                        continue;
                    }
                    result = client.download_file(&download, &partial_path) => result,
                };

                match result {
                    // the partial file now contains the full contents of the download
                    Ok(true) => {
                        // treat rename failures as retryable errors so we do not
                        // mark the download complete before the final file exists.
                        match rename(&partial_path, download.final_path()).await {
                            Ok(()) => {
                                remove_unverified_copy(&download).await;
                                report_outcome(&runner, download, TransferOutcome::Completed).await?;
                            }
                            Err(error) => {
                                let error = anyhow::Error::new(error)
                                    .context(format!("Error renaming file {partial_path:?}"));
                                report_failed_attempt(&runner, &download_sender, download, &error)
                                    .await?;
                            }
                        }
                    }
                    // the download has been paused
                    Ok(false) => {
                        select! {
                            _ = cancellation_token.cancelled() => break,
                            _ = wait_while_paused(&download) => (),
                        }
                        // requeue download, which also reports a cancellation
                        download_sender.send(download).await?;
                    }
                    Err(error) if error.downcast_ref::<OutOfBandwidthError>().is_some() => {
                        error!("Error downloading file: {error:?}");
                        download.pause();
                        download.mark_paused_if_requested();
                        message_sender
                            .send(RunnerMessage::OutOfBandwidth {
                                session_id: *session_id,
                                error: error.to_string(),
                            })
                            .await?;

                        select! {
                            _ = cancellation_token.cancelled() => break,
                            _ = wait_while_paused(&download) => (),
                        }
                        download_sender.send(download).await?;
                    }
                    Err(error) if error.downcast_ref::<ChecksumMismatchError>().is_some() => {
                        let unverified_path = download.unverified_path();
                        error!("Checksum mismatch, saving as {unverified_path:?}");
                        match rename(&partial_path, &unverified_path).await {
                            Ok(()) => {
                                let outcome = TransferOutcome::Unverified(unverified_path);
                                report_outcome(&runner, download, outcome).await?;
                            }
                            Err(error) => {
                                let error = anyhow::Error::new(error)
                                    .context(format!("Error renaming file {partial_path:?}"));
                                report_failed_attempt(&runner, &download_sender, download, &error)
                                    .await?;
                            }
                        }
                    }
                    Err(error) => {
                        report_failed_attempt(&runner, &download_sender, download, &error).await?;
                    }
                }
            }
            else => break,
        }
    }

    Ok(())
}

pub(crate) fn retry_decision(
    elapsed_since_last_retry: Duration,
    retries: u32,
    config: &Config,
) -> RetryDecision {
    if retries >= config.max_retries {
        return RetryDecision::GiveUp;
    }

    let exp = retries.min(31);
    let factor = 1u32 << exp;

    let base_delay = match config.min_retry_delay.checked_mul(factor) {
        Some(d) => d,
        None => config.max_retry_delay,
    };

    let required_delay = base_delay
        .max(config.min_retry_delay)
        .min(config.max_retry_delay);

    if elapsed_since_last_retry >= required_delay {
        RetryDecision::TryNow
    } else {
        RetryDecision::Wait
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::{Download, DownloadDriver};
    use anyhow::anyhow;
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Mutex;
    use tokio::time::{Duration, sleep};

    #[derive(Debug, Clone)]
    pub(crate) enum DriverAction {
        Complete,
        CompleteWithoutPartial,
        Pause,
        PauseThenQuickResume,
        Fail(String),
        OutOfBandwidth,
        Hang,
    }

    #[derive(Clone)]
    pub(crate) struct FakeDriver {
        actions: Arc<Mutex<VecDeque<DriverAction>>>,
        call_count: Arc<AtomicUsize>,
    }

    impl FakeDriver {
        pub(crate) fn new(actions: VecDeque<DriverAction>) -> Self {
            Self {
                actions: Arc::new(Mutex::new(actions)),
                call_count: Arc::new(AtomicUsize::new(0)),
            }
        }

        pub(crate) fn call_count(&self) -> usize {
            self.call_count.load(Ordering::Relaxed)
        }

        async fn run_action(&self, download: &Download, dest_path: &Path) -> anyhow::Result<bool> {
            self.call_count.fetch_add(1, Ordering::Relaxed);
            let action = self
                .actions
                .lock()
                .await
                .pop_front()
                .unwrap_or(DriverAction::Complete);
            match action {
                DriverAction::Complete => {
                    if let Some(parent) = dest_path.parent() {
                        tokio::fs::create_dir_all(parent).await?;
                    }
                    tokio::fs::write(dest_path, b"fake").await?;
                    Ok(true)
                }
                DriverAction::CompleteWithoutPartial => Ok(true),
                DriverAction::Pause => {
                    download.pause();
                    download.mark_paused_if_requested();
                    Ok(false)
                }
                DriverAction::PauseThenQuickResume => {
                    download.pause();
                    download.resume();
                    download.mark_paused_if_requested();
                    Ok(false)
                }
                DriverAction::Fail(message) => Err(anyhow!(message)),
                DriverAction::OutOfBandwidth => Err(super::OutOfBandwidthError.into()),
                DriverAction::Hang => loop {
                    if download.stop.is_cancelled() {
                        return Ok(true);
                    }
                    sleep(Duration::from_millis(50)).await;
                },
            }
        }
    }

    impl DownloadDriver for FakeDriver {
        fn download_file(
            &self,
            download: &Download,
            dest_path: &Path,
        ) -> impl std::future::Future<Output = anyhow::Result<bool>> + Send {
            self.run_action(download, dest_path)
        }
    }
}

#[cfg(test)]
pub(crate) mod checksum_tests;
#[cfg(test)]
pub(crate) mod tests;
