use crate::WorkerHandle;
use crate::config::Config;
use crate::worker::naming::{comparison_key, numbered};
use crate::worker::{
    Download, DownloadDriver, RunnerMessage, TransferOutcome, WorkerPool, spawn_workers,
};
use anyhow::Context;
use log::error;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::Sender as TokioSender;
use tokio_util::sync::CancellationToken;

pub(crate) mod persistence;

#[derive(Debug, Clone)]
pub(crate) enum SessionEvent {
    TransferActive(Box<Download>),
    TransferTerminal(Box<Download>, TransferOutcome),
    Error(String),
    OutOfBandwidth(String),
    Drained,
}

/// Used when MEGA does not say how long its limit lasts, as in MEGA's own SDK.
const DEFAULT_QUOTA_WAIT: Duration = Duration::from_secs(60 * 60);
const MIN_QUOTA_WAIT: Duration = Duration::from_secs(60);
const MAX_QUOTA_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// Downloads paused by MEGA's bandwidth limit and when to try them again.
/// Downloads the user paused are not part of it.
struct QuotaWait {
    /// Wall-clock time, so a computer that was asleep resumes when it wakes up.
    resume_at: SystemTime,
    handles: HashSet<String>,
    /// Downloads the user is trying again before the wait is over.
    resumed_by_user: HashSet<String>,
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
    quota_wait: Option<QuotaWait>,
    paused_by_user: HashSet<String>,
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
            quota_wait: None,
            paused_by_user: HashSet::new(),
        }
    }

    pub(crate) fn set_runner_sender(&mut self, runner_sender: TokioSender<RunnerMessage>) {
        self.runner_sender = Some(runner_sender);
    }

    #[cfg(feature = "gui")]
    pub(crate) fn update_config(&mut self, client: D, config: Config) -> anyhow::Result<()> {
        self.pool.update(client, config);
        if self.worker.is_some() {
            self.start_workers()?;
        }

        Ok(())
    }

    pub(crate) fn handles(&self) -> HashSet<String> {
        self.transfers.keys().cloned().collect()
    }

    #[cfg(feature = "gui")]
    pub(crate) fn transfer(&self, handle: &str) -> Option<&Download> {
        self.transfers.get(handle)
    }

    /// Downloads that are running or waiting for a worker.
    #[cfg(feature = "gui")]
    pub(crate) fn unpaused_transfers(&self) -> impl Iterator<Item = &Download> {
        self.transfers
            .values()
            .filter(|download| !download.is_paused())
    }

    pub(crate) fn is_running(&self) -> bool {
        self.worker.is_some()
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
    /// A download that would share its output path with another file or folder, such as
    /// a file with the same name from another link, is saved under a numbered name.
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
        let downloads: Vec<Download> = downloads.into_iter().collect();
        let mut roots = HashMap::new();
        let mut output_path = |download: &Download| {
            roots
                .entry(download.output_root.clone())
                .or_insert_with_key(|root| resolve_folder(root))
                .join(&download.file_path)
                .join(&download.file_name)
        };
        let mut output_paths: HashSet<String> = self
            .transfers
            .values()
            .map(|download| path_key(&output_path(download)))
            .collect();
        // A file must not take the name of a folder that other files are saved in.
        let folders: HashSet<String> = self
            .transfers
            .values()
            .chain(&downloads)
            .flat_map(|download| folder_keys(&output_path(download)))
            .collect();

        for mut download in downloads {
            if self.transfers.contains_key(&download.node.handle) {
                continue;
            }

            let original_name = download.file_name.clone();
            let mut number = 0;
            loop {
                let key = path_key(&output_path(&download));
                if !folders.contains(&key) && output_paths.insert(key) {
                    break;
                }
                number += 1;
                download.file_name = numbered(&original_name, number);
            }

            // MEGA would refuse it as well, so it waits with the others.
            if let Some(wait) = &mut self.quota_wait
                && SystemTime::now() < wait.resume_at
                && !download.is_paused()
            {
                download.pause();
                wait.handles.insert(download.node.handle.clone());
            }

            self.download_sender
                .send(download.clone())
                .with_context(|| format!("queue {}", download.node.name))?;
            self.transfers
                .insert(download.node.handle.clone(), download);
            added += 1;
        }

        if added > 0 && (self.worker.is_none() || self.pool.has_own_queue()) {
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
                self.paused_by_user.remove(&handle);
                if let Some(wait) = &mut self.quota_wait {
                    wait.handles.remove(&handle);
                }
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
            RunnerMessage::OutOfBandwidth {
                session_id,
                handle,
                error,
                retry_after,
            } if session_id == self.id => {
                // The worker pauses a transfer before it reports the limit. One
                // that is no longer paused was resumed since, so the report is old.
                let is_current = self.transfers.get(&handle).is_some_and(Download::is_paused);
                if is_current {
                    // Every running transfer reports the same limit.
                    if self.quota_wait.is_none() {
                        events.push(SessionEvent::OutOfBandwidth(error));
                    }
                    self.wait_for_quota(handle, retry_after);
                }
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
        let wanted = if self.pool.has_own_queue() {
            self.transfers.len()
        } else {
            self.pool.config().max_workers_bounded()
        };
        let additional = wanted.saturating_sub(state.handles.len());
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

    /// Pauses everything that runs or is queued after one transfer hit the limit.
    fn wait_for_quota(&mut self, limited_handle: String, retry_after: Option<Duration>) {
        let resume_after =
            |wait: Duration| SystemTime::now() + wait.clamp(MIN_QUOTA_WAIT, MAX_QUOTA_WAIT);
        let wait = self.quota_wait.get_or_insert_with(|| QuotaWait {
            resume_at: resume_after(retry_after.unwrap_or(DEFAULT_QUOTA_WAIT)),
            handles: HashSet::new(),
            resumed_by_user: HashSet::new(),
        });
        if let Some(retry_after) = retry_after {
            wait.resume_at = wait.resume_at.max(resume_after(retry_after));
        }

        wait.resumed_by_user.remove(&limited_handle);
        if !self.paused_by_user.contains(&limited_handle) {
            wait.handles.insert(limited_handle);
        }
        for (handle, download) in &self.transfers {
            if !download.is_paused() && !wait.resumed_by_user.contains(handle) {
                download.pause();
                wait.handles.insert(handle.clone());
            }
        }
    }

    /// When downloads paused by the bandwidth limit can be tried again, and how
    /// many there are.
    pub(crate) fn quota_wait(&self) -> Option<(SystemTime, usize)> {
        let wait = self.quota_wait.as_ref()?;
        (!wait.handles.is_empty()).then_some((wait.resume_at, wait.handles.len()))
    }

    /// Resumes the downloads once the wait is over. Returns whether it was.
    pub(crate) fn resume_after_quota(&mut self, now: SystemTime) -> bool {
        let is_over = self
            .quota_wait
            .as_ref()
            .is_some_and(|wait| now >= wait.resume_at);
        if is_over {
            self.end_quota_wait();
        }
        is_over
    }

    /// Resumes everything the bandwidth limit paused, including queued downloads.
    pub(crate) fn end_quota_wait(&mut self) {
        let Some(wait) = self.quota_wait.take() else {
            return;
        };
        for handle in &wait.handles {
            if let Some(download) = self.transfers.get(handle) {
                download.resume();
            }
        }
    }

    /// Remembers that the user paused a download, so only the user resumes it.
    /// Reports from its worker can arrive later than this.
    #[cfg(feature = "gui")]
    pub(crate) fn note_user_pause(&mut self, handle: &str) {
        self.paused_by_user.insert(handle.to_string());
        if let Some(wait) = &mut self.quota_wait {
            wait.handles.remove(handle);
            wait.resumed_by_user.remove(handle);
        }
    }

    /// Remembers that the user resumed a download. It runs until MEGA refuses
    /// it again, whatever other transfers report.
    #[cfg(feature = "gui")]
    pub(crate) fn note_user_resume(&mut self, handle: &str) {
        self.paused_by_user.remove(handle);
        if let Some(wait) = &mut self.quota_wait {
            wait.handles.remove(handle);
            wait.resumed_by_user.insert(handle.to_string());
        }
    }
}

struct WorkerState {
    handles: Vec<WorkerHandle>,
    cancel: CancellationToken,
}

fn path_key(path: &Path) -> String {
    comparison_key(&path.to_string_lossy())
}

/// Keys of the folders that hold a file.
fn folder_keys(file: &Path) -> Vec<String> {
    file.ancestors().skip(1).map(path_key).collect()
}

/// One spelling for a folder that can be written in several ways, such as
/// "downloads" and its full path.
fn resolve_folder(folder: &Path) -> PathBuf {
    std::fs::canonicalize(folder)
        .or_else(|_| std::path::absolute(folder))
        .unwrap_or_else(|_| folder.to_path_buf())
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
pub(crate) mod tests;
