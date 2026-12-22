use super::fake_driver::DriverAction;
use super::{make_download, make_driver, next_message, wait_for_inactive};
use crate::config::Config;
use crate::worker::{RunnerMessage, WorkerPool, spawn_workers};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn test_retry_on_error() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("retry-success.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![
        DriverAction::Fail("first".to_string()),
        DriverAction::Fail("second".to_string()),
        DriverAction::Complete,
    ]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(64);
    let cancel = CancellationToken::new();

    let config = Config {
        max_retries: 3,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::from_millis(1),
        ..Default::default()
    };

    let workers = spawn_workers(
        WorkerPool::new(driver.clone(), Arc::new(config)),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        1,
    );

    download_sender
        .send(download)
        .await
        .expect("enqueue download");
    wait_for_inactive(&mut message_receiver, 1).await;
    assert_eq!(driver.call_count(), 3);

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_rename_failure_is_reported_and_not_marked_inactive_immediately() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("rename-fail.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![DriverAction::CompleteWithoutPartial]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(64);
    let cancel = CancellationToken::new();

    let config = Config {
        max_retries: 1,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::from_millis(1),
        ..Default::default()
    };

    let workers = spawn_workers(
        WorkerPool::new(driver, Arc::new(config)),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        1,
    );

    download_sender
        .send(download)
        .await
        .expect("enqueue download");

    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Active { .. }
    ));
    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Error { .. }
    ));

    let mut saw_max_retries_error = false;
    let mut saw_inactive = false;
    while !(saw_max_retries_error && saw_inactive) {
        match next_message(&mut message_receiver).await {
            RunnerMessage::Error { error, .. } => {
                if error.contains("Max retries reached") {
                    saw_max_retries_error = true;
                }
            }
            RunnerMessage::OutOfBandwidth { .. } => (),
            RunnerMessage::Inactive { .. } => saw_inactive = true,
            RunnerMessage::Active { .. } => (),
            RunnerMessage::Finished => (),
        }
    }

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_max_retries_exceeded() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("retry-fail.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![
        DriverAction::Fail("first".to_string()),
        DriverAction::Fail("second".to_string()),
        DriverAction::Fail("third".to_string()),
    ]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(64);
    let cancel = CancellationToken::new();

    let config = Config {
        max_retries: 2,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::from_millis(1),
        ..Default::default()
    };

    let workers = spawn_workers(
        WorkerPool::new(driver.clone(), Arc::new(config)),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        1,
    );

    download_sender
        .send(download)
        .await
        .expect("enqueue download");

    let mut saw_max_retries_error = false;
    let mut saw_inactive = false;
    while !(saw_max_retries_error && saw_inactive) {
        match next_message(&mut message_receiver).await {
            RunnerMessage::Error { error, .. } => {
                if error.contains("Max retries reached") {
                    saw_max_retries_error = true;
                }
            }
            RunnerMessage::OutOfBandwidth { .. } => (),
            RunnerMessage::Inactive { .. } => saw_inactive = true,
            RunnerMessage::Active { .. } => (),
            RunnerMessage::Finished => (),
        }
    }
    assert_eq!(driver.call_count(), 2);

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}
