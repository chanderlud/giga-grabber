//! Tests for the worker and the helpers shared with session, CLI and app tests.

use crate::MegaFile;
use crate::client::tests::file_node;
use crate::worker::{Download, PauseState, RunnerMessage};
use fake_driver::{DriverAction, FakeDriver};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc::Receiver;
use tokio::time::{sleep, timeout};

mod cancellation;
mod checksums;
pub(crate) mod fake_driver;
pub(crate) mod mega_server;
mod mega_transfers;
mod pausing;
mod queue;
mod retries;
pub(crate) mod share_server;
#[cfg(feature = "gui")]
mod speed;
#[cfg(feature = "gui")]
pub(crate) mod system_downloads;

pub(crate) fn make_download(name: &str, size: u64, dir: PathBuf) -> Download {
    let node = file_node(format!("handle-{name}"), name.to_string(), size);
    let file = MegaFile::new(node, dir);
    Download::new(&file, Path::new("downloads"))
}

pub(crate) fn make_driver(actions: Vec<DriverAction>) -> FakeDriver {
    FakeDriver::new(VecDeque::from(actions))
}

pub(crate) async fn next_message(receiver: &mut Receiver<RunnerMessage>) -> RunnerMessage {
    timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("message timeout")
        .expect("message channel closed")
}

pub(crate) async fn wait_for_paused(download: &Download) {
    timeout(Duration::from_secs(3), async {
        loop {
            if download.pause_state() == PauseState::Paused {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("pause state was never reached");
}

async fn wait_for_inactive(receiver: &mut Receiver<RunnerMessage>, expected: usize) {
    let mut inactive = 0usize;
    while inactive < expected {
        if matches!(next_message(receiver).await, RunnerMessage::Inactive { .. }) {
            inactive += 1;
        }
    }
}

pub(crate) async fn wait_for_driver_calls(driver: &FakeDriver, expected: usize) {
    timeout(Duration::from_secs(3), async {
        loop {
            if driver.call_count() >= expected {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("driver call count timeout");
}
