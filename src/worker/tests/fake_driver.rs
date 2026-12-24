//! A download driver that follows a script and never touches the network.

use crate::worker::{Download, DownloadDriver, OutOfBandwidthError};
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
    OutOfBandwidth(Option<Duration>),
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
            DriverAction::OutOfBandwidth(retry_after) => {
                Err(OutOfBandwidthError { retry_after }.into())
            }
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
