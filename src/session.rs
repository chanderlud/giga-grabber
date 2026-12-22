use crate::WorkerHandle;
use crate::config::Config;
use crate::local_name::{comparison_key, numbered};
use crate::worker::{
    Download, DownloadDriver, RunnerMessage, TransferOutcome, WorkerPool, spawn_workers,
};
use anyhow::Context;
use log::error;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc::Sender as TokioSender;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub(crate) enum SessionEvent {
    TransferActive(Box<Download>),
    TransferTerminal(Box<Download>, TransferOutcome),
    Error(String),
    OutOfBandwidth(String),
    Drained,
}

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct TransferSession<D: DownloadDriver> {
    id: u64,
    pool: Arc<WorkerPool<D>>,
    runner_sender: Option<TokioSender<RunnerMessage>>,
    download_sender: kanal::Sender<Download>,
    download_receiver: kanal::AsyncReceiver<Download>,
    worker: Option<WorkerState>,
    transfers: HashMap<String, Download>,
    active_handles: HashSet<String>,
}

impl<D: DownloadDriver> TransferSession<D> {
    pub(crate) fn new(client: D, config: Config) -> Self {
        let (download_sender, download_receiver) = kanal::unbounded();

        Self {
            id: NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed),
            pool: WorkerPool::new(client, Arc::new(config)),
            runner_sender: None,
            download_sender,
            download_receiver: download_receiver.to_async(),
            worker: None,
            transfers: HashMap::new(),
            active_handles: HashSet::new(),
        }
    }

    pub(crate) fn set_runner_sender(&mut self, runner_sender: TokioSender<RunnerMessage>) {
        self.runner_sender = Some(runner_sender);
    }

    #[cfg(any(feature = "gui", test))]
    pub(crate) fn update_config(&mut self, client: D, config: Config) -> anyhow::Result<()> {
        self.pool.update(client, config);
        if self.worker.is_some() {
            self.start_workers()?;
        }

        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn contains_transfer(&self, handle: &str) -> bool {
        self.transfers.contains_key(handle)
    }

    pub(crate) fn handles(&self) -> HashSet<String> {
        self.transfers.keys().cloned().collect()
    }

    #[cfg(feature = "gui")]
    pub(crate) fn transfer(&self, handle: &str) -> Option<&Download> {
        self.transfers.get(handle)
    }

    #[cfg(test)]
    pub(crate) fn has_live_transfers(&self) -> bool {
        !self.transfers.is_empty()
    }

    pub(crate) fn is_running(&self) -> bool {
        self.worker.is_some()
    }

    #[cfg(test)]
    pub(crate) fn active_count(&self) -> usize {
        self.active_handles.len()
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.transfers
            .len()
            .saturating_sub(self.active_handles.len())
    }

    /// Queues new downloads on the session channel and tracks them in this session.
    ///
    /// Returns how many transfers were **newly** queued. Downloads whose `node.handle`
    /// already exists in this session are skipped (append is idempotent per handle).
    /// A download that would share its output path with a live one, such as a file with
    /// the same name from another link, is saved under a numbered name.
    pub(crate) fn add_downloads(
        &mut self,
        downloads: impl IntoIterator<Item = Download>,
    ) -> anyhow::Result<usize> {
        if self.worker.is_none() {
            self.runner_sender
                .as_ref()
                .context("runner sender not available")?;
        }

        let mut added = 0usize;
        let mut output_paths: HashSet<String> = self.transfers.values().map(output_key).collect();

        for mut download in downloads {
            if self.transfers.contains_key(&download.node.handle) {
                continue;
            }

            let original_name = download.file_name.clone();
            let mut number = 0;
            while !output_paths.insert(output_key(&download)) {
                number += 1;
                download.file_name = numbered(&original_name, number);
            }

            self.download_sender
                .send(download.clone())
                .with_context(|| format!("queue {}", download.node.name))?;
            self.transfers
                .insert(download.node.handle.clone(), download);
            added += 1;
        }

        if added > 0 && self.worker.is_none() {
            self.start_workers()?;
        }

        Ok(added)
    }

    pub(crate) fn handle_runner_message(&mut self, message: RunnerMessage) -> Vec<SessionEvent> {
        let mut events = Vec::new();

        match message {
            RunnerMessage::Active {
                session_id,
                download,
            } if session_id == self.id => {
                let handle = download.node.handle.clone();
                self.active_handles.insert(handle.clone());
                self.transfers
                    .entry(handle)
                    .or_insert_with(|| Download::clone(&download));
                events.push(SessionEvent::TransferActive(download));
            }
            RunnerMessage::Inactive {
                session_id,
                handle,
                outcome,
            } if session_id == self.id => {
                self.active_handles.remove(&handle);
                if let Some(download) = self.transfers.remove(&handle) {
                    events.push(SessionEvent::TransferTerminal(Box::new(download), outcome));
                }
                if self.transfers.is_empty() {
                    events.push(SessionEvent::Drained);
                }
            }
            RunnerMessage::Error { session_id, error } if session_id == self.id => {
                events.push(SessionEvent::Error(error))
            }
            RunnerMessage::OutOfBandwidth { session_id, error } if session_id == self.id => {
                self.pause_all_transfers();
                events.push(SessionEvent::OutOfBandwidth(error));
            }
            RunnerMessage::Finished if self.transfers.is_empty() => {
                events.push(SessionEvent::Drained);
            }
            _ => {}
        }

        events
    }

    pub(crate) fn abort_background(&mut self) {
        for download in self.transfers.values() {
            download.cancel();
        }

        self.drain_download_queue();
        self.transfers.clear();
        self.active_handles.clear();
        self.finish_background();
    }

    pub(crate) async fn finish(&mut self) {
        if let Some(state) = self.worker.take() {
            state.cancel.cancel();
            state.join_handles().await;
        }
    }

    pub(crate) fn finish_background(&mut self) {
        if let Some(state) = self.worker.take() {
            state.cancel.cancel();
            tokio::spawn(state.join_handles());
        }
    }

    fn start_workers(&mut self) -> anyhow::Result<()> {
        let runner_sender = self
            .runner_sender
            .clone()
            .context("runner sender not available")?;
        let state = self.worker.get_or_insert_with(|| WorkerState {
            handles: Vec::new(),
            cancel: CancellationToken::new(),
        });
        // Reuse existing tasks after a shrink. Admission enforces the current
        // limit even while transfers started under the old limit are finishing.
        let additional = self
            .pool
            .config()
            .max_workers_bounded()
            .saturating_sub(state.handles.len());
        state.handles.extend(spawn_workers(
            self.pool.clone(),
            self.download_receiver.clone(),
            self.download_sender.clone_async(),
            (runner_sender, self.id),
            state.cancel.clone(),
            additional,
        ));

        Ok(())
    }

    fn drain_download_queue(&mut self) {
        while let Ok(Some(download)) = self.download_receiver.try_recv() {
            download.cancel();
        }
    }

    fn pause_all_transfers(&self) {
        for download in self.transfers.values() {
            download.pause();
        }
    }
}

struct WorkerState {
    handles: Vec<WorkerHandle>,
    cancel: CancellationToken,
}

fn output_key(download: &Download) -> String {
    comparison_key(&download.final_path().to_string_lossy())
}

impl WorkerState {
    async fn join_handles(self) {
        for handle in self.handles {
            match handle.await {
                Err(error) => error!("worker panicked: {error:?}"),
                Ok(Err(error)) => error!("worker failed: {error:?}"),
                Ok(Ok(())) => (),
            }
        }
    }
}

#[cfg(test)]
mod limits_tests;
#[cfg(test)]
mod naming_tests;
#[cfg(test)]
mod outcome_tests;

#[cfg(test)]
mod tests {
    use super::{SessionEvent, TransferOutcome, TransferSession};
    use crate::config::Config;
    use crate::worker::fake::{DriverAction, FakeDriver};
    use crate::worker::tests::{
        make_download, next_message, wait_for_driver_calls, wait_for_paused,
    };
    use crate::worker::{Download, RunnerMessage};
    use std::collections::VecDeque;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::sync::mpsc::channel;
    use tokio::time::{sleep, timeout};

    fn make_driver(actions: Vec<DriverAction>) -> FakeDriver {
        FakeDriver::new(VecDeque::from(actions))
    }

    #[tokio::test]
    async fn test_add_downloads_requires_runner_sender_before_mutating_state() {
        let temp = TempDir::new().expect("temp dir");
        let download = make_download("missing-runner.bin", 1024, temp.path().to_path_buf());
        let mut session =
            TransferSession::new(make_driver(vec![DriverAction::Complete]), Config::default());

        let error = session
            .add_downloads(vec![download.clone()])
            .expect_err("queueing without a runner sender should fail");

        assert!(error.to_string().contains("runner sender not available"));
        assert!(!session.has_live_transfers());
        assert_eq!(session.pending_count(), 0);
        assert!(!session.contains_transfer(&download.node.handle));
    }

    #[tokio::test]
    async fn test_session_append_keeps_single_active_session_until_all_transfers_finish() {
        let temp = TempDir::new().expect("temp dir");
        let first = make_download("first.bin", 1024, temp.path().to_path_buf());
        let second = make_download("second.bin", 1024, temp.path().to_path_buf());
        let driver = make_driver(vec![DriverAction::Hang, DriverAction::Complete]);
        let (runner_sender, mut runner_receiver) = channel(64);

        let mut session = TransferSession::new(driver.clone(), Config::default());
        session.set_runner_sender(runner_sender);
        assert_eq!(
            session
                .add_downloads(vec![first.clone()])
                .expect("queue first"),
            1
        );
        assert!(session.is_running());
        assert!(session.contains_transfer(&first.node.handle));

        let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
        assert!(matches!(
            events.as_slice(),
            [SessionEvent::TransferActive(_)]
        ));
        assert_eq!(session.active_count(), 1);
        assert_eq!(session.pending_count(), 0);

        assert_eq!(
            session
                .add_downloads(vec![second.clone()])
                .expect("queue second"),
            1
        );
        assert!(session.contains_transfer(&second.node.handle));
        assert_eq!(session.pending_count(), 1);

        first.stop.cancel();
        wait_for_driver_calls(&driver, 2).await;

        let mut saw_drained = false;
        timeout(Duration::from_secs(3), async {
            while !saw_drained {
                for event in session.handle_runner_message(next_message(&mut runner_receiver).await)
                {
                    if matches!(event, SessionEvent::Drained) {
                        saw_drained = true;
                    }
                }
            }
        })
        .await
        .expect("session drain timeout");

        assert!(!session.has_live_transfers());
        session.finish().await;
    }

    #[tokio::test]
    async fn test_runner_finished_when_empty_emits_drained() {
        let mut session = TransferSession::new(make_driver(vec![]), Config::default());
        let (runner_sender, _runner_receiver) = channel(8);
        session.set_runner_sender(runner_sender);

        let events = session.handle_runner_message(RunnerMessage::Finished);
        assert!(matches!(events.as_slice(), [SessionEvent::Drained]));
    }

    #[tokio::test]
    async fn test_runner_finished_when_transfers_remain_is_noop() {
        let temp = TempDir::new().expect("temp dir");
        let download = make_download("pending.bin", 1024, temp.path().to_path_buf());
        let mut session =
            TransferSession::new(make_driver(vec![DriverAction::Complete]), Config::default());
        let (runner_sender, _runner_receiver) = channel(8);
        session.set_runner_sender(runner_sender);
        session
            .add_downloads(vec![download.clone()])
            .expect("queue download");

        let events = session.handle_runner_message(RunnerMessage::Finished);
        assert!(events.is_empty());
        assert!(session.contains_transfer(&download.node.handle));

        session.abort_background();
    }

    #[tokio::test]
    async fn test_session_ignores_stale_runner_messages_from_old_session() {
        let temp = TempDir::new().expect("temp dir");
        let download = make_download("fresh.bin", 1024, temp.path().to_path_buf());
        let mut session =
            TransferSession::new(make_driver(vec![DriverAction::Complete]), Config::default());
        let (runner_sender, _runner_receiver) = channel(8);
        session.set_runner_sender(runner_sender);
        session
            .add_downloads(vec![download.clone()])
            .expect("queue download");

        let stale_active = session.handle_runner_message(RunnerMessage::Active {
            session_id: 0,
            download: Box::new(download.clone()),
        });
        let stale_inactive = session.handle_runner_message(RunnerMessage::Inactive {
            session_id: 0,
            handle: download.node.handle.clone(),
            outcome: TransferOutcome::Completed,
        });
        let stale_error = session.handle_runner_message(RunnerMessage::Error {
            session_id: 0,
            error: "stale".to_string(),
        });

        assert!(stale_active.is_empty());
        assert!(stale_inactive.is_empty());
        assert!(stale_error.is_empty());
        assert!(session.contains_transfer(&download.node.handle));
        assert_eq!(session.pending_count(), 1);

        session.abort_background();
    }

    #[tokio::test]
    async fn test_session_stays_alive_while_download_is_paused() {
        let temp = TempDir::new().expect("temp dir");
        let download = make_download("paused.bin", 1024, temp.path().to_path_buf());
        let driver = make_driver(vec![DriverAction::Pause, DriverAction::Complete]);
        let (runner_sender, mut runner_receiver) = channel(64);

        let mut session = TransferSession::new(driver, Config::default());
        session.set_runner_sender(runner_sender);
        session
            .add_downloads(vec![download.clone()])
            .expect("queue download");

        let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
        assert!(matches!(
            events.as_slice(),
            [SessionEvent::TransferActive(_)]
        ));
        wait_for_paused(&download).await;
        sleep(Duration::from_millis(100)).await;

        assert!(session.has_live_transfers());
        assert_eq!(session.active_count(), 1);

        download.resume();

        let mut saw_drained = false;
        timeout(Duration::from_secs(3), async {
            while !saw_drained {
                for event in session.handle_runner_message(next_message(&mut runner_receiver).await)
                {
                    if matches!(event, SessionEvent::Drained) {
                        saw_drained = true;
                    }
                }
            }
        })
        .await
        .expect("session drain timeout");

        assert!(!session.has_live_transfers());
        session.finish().await;
    }

    #[tokio::test]
    async fn test_pausing_before_queueing_keeps_restored_download_paused() {
        let temp = TempDir::new().expect("temp dir");
        let node = crate::mega_client::Node::test_file(
            "handle-restored-video.mkv",
            "restored-video.mkv",
            2_097_152,
        );
        let file = crate::MegaFile::new(node, temp.path().to_path_buf());
        tokio::fs::write(
            temp.path().join("restored-video.mkv.partial"),
            vec![0_u8; 524_288],
        )
        .await
        .expect("write durable partial");
        let download = Download::restore(&file)
            .await
            .expect("inspect restored download")
            .expect("final file must not exist");
        let driver = make_driver(vec![DriverAction::Complete]);
        let (runner_sender, mut runner_receiver) = channel(64);
        let mut session = TransferSession::new(driver.clone(), Config::default());
        session.set_runner_sender(runner_sender);

        assert_eq!(download.downloaded.load(Ordering::Relaxed), 524_288);
        #[cfg(feature = "gui")]
        assert_eq!(download.progress(), 0.25);

        session
            .add_downloads(vec![download.clone()])
            .expect("queue paused restored download");

        wait_for_paused(&download).await;
        sleep(Duration::from_millis(150)).await;
        assert!(download.is_paused());
        assert!(session.has_live_transfers());
        assert_eq!(session.active_count(), 0);
        assert_eq!(session.pending_count(), 1);
        assert_eq!(driver.call_count(), 0);
        assert!(
            runner_receiver.try_recv().is_err(),
            "paused restored download became active before resume"
        );

        download.resume();

        let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
        assert!(matches!(
            events.as_slice(),
            [SessionEvent::TransferActive(_)]
        ));
        let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::Drained))
        );
        assert_eq!(driver.call_count(), 1);
        assert!(!session.has_live_transfers());
        session.finish().await;
    }

    #[tokio::test]
    async fn test_session_out_of_bandwidth_pauses_tracked_downloads() {
        let temp = TempDir::new().expect("temp dir");
        let first = make_download("bandwidth-first.bin", 1024, temp.path().to_path_buf());
        let second = make_download("bandwidth-second.bin", 1024, temp.path().to_path_buf());
        let mut session = TransferSession::new(
            make_driver(vec![DriverAction::Hang, DriverAction::Hang]),
            Config::default(),
        );
        let (runner_sender, _runner_receiver) = channel(64);
        session.set_runner_sender(runner_sender);
        session
            .add_downloads(vec![first.clone(), second.clone()])
            .expect("queue downloads");

        let events = session.handle_runner_message(RunnerMessage::OutOfBandwidth {
            session_id: session.id,
            error: "MEGA is out of bandwidth".to_string(),
        });

        assert!(matches!(
            events.as_slice(),
            [SessionEvent::OutOfBandwidth(error)] if error.contains("out of bandwidth")
        ));
        assert!(first.is_paused());
        assert!(second.is_paused());

        session.abort_background();
    }

    async fn drain_errors(
        session: &mut TransferSession<FakeDriver>,
        receiver: &mut tokio::sync::mpsc::Receiver<RunnerMessage>,
    ) -> Vec<String> {
        timeout(Duration::from_secs(5), async {
            let mut errors = Vec::new();
            while session.has_live_transfers() {
                for event in session.handle_runner_message(next_message(receiver).await) {
                    if let SessionEvent::Error(error) = event {
                        errors.push(error);
                    }
                }
            }
            errors
        })
        .await
        .expect("session did not drain")
    }

    #[tokio::test]
    async fn existing_worker_honors_lower_retry_limit_after_apply() {
        let temp = TempDir::new().expect("temp dir");
        let download = make_download("archive.zip", 4, temp.path().to_path_buf());
        let driver = make_driver(vec![
            DriverAction::Pause,
            DriverAction::Fail("connection reset".into()),
            DriverAction::Complete,
        ]);
        let config = Config {
            max_workers: 1,
            max_retries: 3,
            min_retry_delay: Duration::ZERO,
            max_retry_delay: Duration::ZERO,
            ..Config::default()
        };
        let mut session = TransferSession::new(driver.clone(), config.clone());
        let (sender, mut receiver) = channel(16);
        session.set_runner_sender(sender);
        session.add_downloads([download.clone()]).unwrap();
        wait_for_paused(&download).await;

        session
            .update_config(
                driver.clone(),
                Config {
                    max_retries: 1,
                    ..config
                },
            )
            .unwrap();
        download.resume();
        let errors = drain_errors(&mut session, &mut receiver).await;
        session.finish().await;

        assert_eq!(
            errors,
            ["connection reset", "Max retries reached for archive.zip"]
        );
        assert_eq!(
            driver.call_count(),
            2,
            "retried after reaching the new limit"
        );
        assert!(!temp.path().join("archive.zip").try_exists().unwrap());
    }

    #[tokio::test]
    async fn waiting_retry_rechecks_applied_limit_before_starting() {
        let temp = TempDir::new().unwrap();
        let waiting_dir = temp.path().join("retry");
        let first = make_download("active.zip", 1024, temp.path().to_owned());
        let retry = make_download("index.txt", 1024, waiting_dir.clone());
        retry.record_failure("connection reset".to_string()).await;
        let driver = make_driver(vec![DriverAction::Hang, DriverAction::Complete]);
        let config = Config {
            max_workers: 2,
            concurrency_budget: 1,
            min_retry_delay: Duration::ZERO,
            max_retry_delay: Duration::ZERO,
            ..Config::default()
        };
        let mut session = TransferSession::new(driver.clone(), config.clone());
        let (sender, mut receiver) = channel(16);
        session.set_runner_sender(sender);
        session.add_downloads([first.clone()]).unwrap();
        wait_for_driver_calls(&driver, 1).await;
        session.add_downloads([retry]).unwrap();
        // The worker creates the destination after checking retry eligibility
        // and before acquiring capacity. The first file still holds the budget.
        timeout(Duration::from_secs(5), async {
            while !tokio::fs::try_exists(&waiting_dir).await.unwrap() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        session
            .update_config(
                driver.clone(),
                Config {
                    max_retries: 1,
                    ..config
                },
            )
            .unwrap();
        first.cancel();
        let errors = drain_errors(&mut session, &mut receiver).await;
        session.finish().await;
        assert_eq!(errors, ["Max retries reached for index.txt"]);
        assert_eq!(driver.call_count(), 1);
    }

    #[tokio::test]
    async fn applying_shorter_backoff_releases_a_download_already_waiting_to_retry() {
        let temp = TempDir::new().expect("temp dir");
        let download = make_download("recording.flac", 4, temp.path().to_path_buf());
        let driver = make_driver(vec![
            DriverAction::Fail("connection reset".into()),
            DriverAction::Complete,
        ]);
        let config = Config {
            max_workers: 1,
            min_retry_delay: Duration::from_secs(60),
            max_retry_delay: Duration::from_secs(60),
            ..Config::default()
        };
        let mut session = TransferSession::new(driver.clone(), config.clone());
        let (sender, mut receiver) = channel(16);
        session.set_runner_sender(sender);
        session.add_downloads([download]).unwrap();
        session.handle_runner_message(next_message(&mut receiver).await);
        let events = session.handle_runner_message(next_message(&mut receiver).await);
        assert!(matches!(events.as_slice(), [SessionEvent::Error(e)] if e == "connection reset"));

        session
            .update_config(
                driver.clone(),
                Config {
                    min_retry_delay: Duration::ZERO,
                    max_retry_delay: Duration::ZERO,
                    ..config
                },
            )
            .unwrap();
        let errors = drain_errors(&mut session, &mut receiver).await;
        session.finish().await;

        assert!(errors.is_empty(), "unexpected retry errors: {errors:?}");
        assert_eq!(driver.call_count(), 2);
        assert_eq!(
            std::fs::read(temp.path().join("recording.flac")).unwrap(),
            b"fake"
        );
    }

    #[tokio::test]
    async fn resumed_and_appended_downloads_use_the_rebuilt_client_after_apply() {
        let temp = TempDir::new().expect("temp dir");
        let first = make_download("concert.flac", 4, temp.path().to_path_buf());
        let second = make_download("cover.jpg", 4, temp.path().to_path_buf());
        let original = make_driver(vec![DriverAction::Pause]);
        let rebuilt = make_driver(vec![DriverAction::Complete, DriverAction::Complete]);
        let config = Config {
            max_workers: 1,
            ..Config::default()
        };
        let mut session = TransferSession::new(original.clone(), config.clone());
        let (sender, mut receiver) = channel(16);
        session.set_runner_sender(sender);
        session.add_downloads([first.clone()]).unwrap();
        wait_for_paused(&first).await;

        session
            .update_config(
                rebuilt.clone(),
                Config {
                    timeout: config.timeout + Duration::from_secs(1),
                    ..config
                },
            )
            .unwrap();
        session.add_downloads([second]).unwrap();
        first.resume();
        let errors = drain_errors(&mut session, &mut receiver).await;
        session.finish().await;

        assert!(errors.is_empty(), "unexpected download errors: {errors:?}");
        assert_eq!(
            rebuilt.call_count(),
            2,
            "both downloads must use the rebuilt client"
        );
        assert_eq!(
            original.call_count(),
            1,
            "only the pre-Apply attempt uses the original"
        );
        for name in ["concert.flac", "cover.jpg"] {
            assert_eq!(std::fs::read(temp.path().join(name)).unwrap(), b"fake");
        }
    }

    #[tokio::test]
    async fn test_session_uses_live_config_updates_for_active_transfers() {
        let temp = TempDir::new().expect("temp dir");
        let first = make_download("snapshot-first.bin", 1024, temp.path().to_path_buf());
        let second = make_download("snapshot-second.bin", 1024, temp.path().to_path_buf());
        let driver = make_driver(vec![DriverAction::Hang, DriverAction::Complete]);
        let (runner_sender, mut runner_receiver) = channel(64);
        let config = Config {
            max_workers: 1,
            ..Default::default()
        };

        let mut session = TransferSession::new(driver.clone(), config.clone());
        session.set_runner_sender(runner_sender);

        session
            .add_downloads(vec![first.clone()])
            .expect("queue downloads");

        let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
        assert!(matches!(
            events.as_slice(),
            [SessionEvent::TransferActive(_)]
        ));
        wait_for_driver_calls(&driver, 1).await;
        assert_eq!(session.active_count(), 1);
        assert_eq!(session.pending_count(), 0);

        session
            .update_config(
                driver.clone(),
                Config {
                    max_workers: 2,
                    ..config
                },
            )
            .expect("apply updated configuration");
        session
            .add_downloads(vec![second.clone()])
            .expect("queue second download after applying configuration");

        timeout(Duration::from_secs(3), async {
            loop {
                let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
                if events
                    .iter()
                    .any(|event| matches!(event, SessionEvent::TransferActive(download) if download.node.handle == second.node.handle))
                {
                    break;
                }
            }
        })
        .await
        .expect("second download never became active");

        second.stop.cancel();
        first.stop.cancel();
        session.finish().await;
    }
}
