use crate::WorkerHandle;
use crate::config::Config;
use crate::local_name::{comparison_key, numbered};
use crate::worker::{
    Download, DownloadDriver, RunnerMessage, TransferOutcome, WorkerPool, spawn_workers,
};
use anyhow::Context;
use log::error;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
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
mod tests;
