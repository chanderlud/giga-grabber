use super::fake_driver::DriverAction;
use super::{make_download, make_driver, next_message, wait_for_driver_calls, wait_for_paused};
use crate::config::Config;
use crate::worker::{RunnerMessage, TransferOutcome, WorkerPool, spawn_workers};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn test_cancel_before_active() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("cancel-before.bin", 1024, temp.path().to_path_buf());
    download.stop.cancel();

    let driver = make_driver(vec![DriverAction::Complete]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(32);
    let cancel = CancellationToken::new();
    let config = Arc::new(Config::default());
    let workers = spawn_workers(
        WorkerPool::new(driver.clone(), config),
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
        RunnerMessage::Inactive {
            outcome: TransferOutcome::Cancelled,
            ..
        }
    ));
    assert_eq!(driver.call_count(), 0);

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_cancel_while_active() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("cancel-active.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![DriverAction::Hang]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(32);
    let cancel = CancellationToken::new();
    let config = Arc::new(Config::default());
    let workers = spawn_workers(
        WorkerPool::new(driver, config),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        1,
    );

    download_sender
        .send(download.clone())
        .await
        .expect("enqueue download");

    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Active { .. }
    ));
    download.stop.cancel();
    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Inactive { .. }
    ));

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_pause_then_cancel() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("pause-cancel.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![DriverAction::Pause]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(32);
    let cancel = CancellationToken::new();
    let config = Arc::new(Config::default());
    let workers = spawn_workers(
        WorkerPool::new(driver, config),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        1,
    );

    download_sender
        .send(download.clone())
        .await
        .expect("enqueue download");
    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Active { .. }
    ));
    wait_for_paused(&download).await;
    download.stop.cancel();

    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Inactive { .. }
    ));

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_cancel_during_pause_requeue_emits_single_inactive_and_clears_active() {
    let temp = TempDir::new().expect("temp dir");
    let requeued = make_download("pause-requeue-cancel.bin", 1024, temp.path().to_path_buf());
    let blocker = make_download("pause-requeue-blocker.bin", 1024, temp.path().to_path_buf());
    let requeued_handle = requeued.node.handle.clone();
    let blocker_handle = blocker.node.handle.clone();
    let driver = make_driver(vec![DriverAction::PauseThenQuickResume, DriverAction::Hang]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(64);
    let cancel = CancellationToken::new();
    let config = Arc::new(Config::default());
    let workers = spawn_workers(
        WorkerPool::new(driver.clone(), config),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        1,
    );

    download_sender
        .send(requeued.clone())
        .await
        .expect("enqueue requeued download");
    download_sender
        .send(blocker.clone())
        .await
        .expect("enqueue blocker download");

    let mut active_handles = HashSet::new();
    let mut requeued_inactive = 0usize;
    let mut blocker_inactive = 0usize;
    let mut saw_requeued_active = false;
    let mut saw_blocker_active = false;

    while !(saw_requeued_active && saw_blocker_active) {
        match next_message(&mut message_receiver).await {
            RunnerMessage::Active { download, .. } => {
                if download.node.handle == requeued_handle {
                    saw_requeued_active = true;
                }
                if download.node.handle == blocker_handle {
                    saw_blocker_active = true;
                }
                active_handles.insert(download.node.handle);
            }
            RunnerMessage::Inactive { handle, .. } => {
                if handle == requeued_handle {
                    requeued_inactive += 1;
                } else if handle == blocker_handle {
                    blocker_inactive += 1;
                }
                active_handles.remove(&handle);
            }
            RunnerMessage::Error { .. } | RunnerMessage::OutOfBandwidth { .. } => (),
            RunnerMessage::Finished => (),
        }
    }

    wait_for_driver_calls(&driver, 2).await;
    requeued.stop.cancel();
    blocker.stop.cancel();

    timeout(Duration::from_secs(3), async {
        while requeued_inactive < 1 || blocker_inactive < 1 {
            match next_message(&mut message_receiver).await {
                RunnerMessage::Active { download, .. } => {
                    active_handles.insert(download.node.handle);
                }
                RunnerMessage::Inactive { handle, .. } => {
                    if handle == requeued_handle {
                        requeued_inactive += 1;
                    } else if handle == blocker_handle {
                        blocker_inactive += 1;
                    }
                    active_handles.remove(&handle);
                }
                RunnerMessage::Error { .. } | RunnerMessage::OutOfBandwidth { .. } => (),
                RunnerMessage::Finished => (),
            }
        }
    })
    .await
    .expect("expected inactive messages for canceled downloads");

    assert_eq!(requeued_inactive, 1);
    assert!(
        !active_handles.contains(&requeued_handle),
        "requeued task remained active after cancel"
    );
    assert!(
        !active_handles.contains(&blocker_handle),
        "blocker task remained active after cancel"
    );
    assert!(
        active_handles.is_empty(),
        "all active entries should be cleared after cancel handling"
    );

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_cancel_during_retry_requeue_emits_single_inactive_and_clears_active() {
    let temp = TempDir::new().expect("temp dir");
    let requeued = make_download("retry-requeue-cancel.bin", 1024, temp.path().to_path_buf());
    let blocker = make_download("retry-requeue-blocker.bin", 1024, temp.path().to_path_buf());
    let requeued_handle = requeued.node.handle.clone();
    let blocker_handle = blocker.node.handle.clone();
    let driver = make_driver(vec![
        DriverAction::Fail("retry me".to_string()),
        DriverAction::Hang,
    ]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(64);
    let cancel = CancellationToken::new();
    let config = Arc::new(Config {
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        ..Default::default()
    });
    let workers = spawn_workers(
        WorkerPool::new(driver.clone(), config),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        1,
    );

    download_sender
        .send(requeued.clone())
        .await
        .expect("enqueue requeued download");
    download_sender
        .send(blocker.clone())
        .await
        .expect("enqueue blocker download");

    let mut active_handles = HashSet::new();
    let mut requeued_inactive = 0usize;
    let mut blocker_inactive = 0usize;
    let mut saw_requeued_active = false;
    let mut saw_blocker_active = false;

    while !(saw_requeued_active && saw_blocker_active) {
        match next_message(&mut message_receiver).await {
            RunnerMessage::Active { download, .. } => {
                if download.node.handle == requeued_handle {
                    saw_requeued_active = true;
                }
                if download.node.handle == blocker_handle {
                    saw_blocker_active = true;
                }
                active_handles.insert(download.node.handle);
            }
            RunnerMessage::Inactive { handle, .. } => {
                if handle == requeued_handle {
                    requeued_inactive += 1;
                } else if handle == blocker_handle {
                    blocker_inactive += 1;
                }
                active_handles.remove(&handle);
            }
            RunnerMessage::Error { .. } | RunnerMessage::OutOfBandwidth { .. } => (),
            RunnerMessage::Finished => (),
        }
    }

    wait_for_driver_calls(&driver, 2).await;
    requeued.stop.cancel();
    blocker.stop.cancel();

    timeout(Duration::from_secs(3), async {
        while requeued_inactive < 1 || blocker_inactive < 1 {
            match next_message(&mut message_receiver).await {
                RunnerMessage::Active { download, .. } => {
                    active_handles.insert(download.node.handle);
                }
                RunnerMessage::Inactive { handle, .. } => {
                    if handle == requeued_handle {
                        requeued_inactive += 1;
                    } else if handle == blocker_handle {
                        blocker_inactive += 1;
                    }
                    active_handles.remove(&handle);
                }
                RunnerMessage::Error { .. } | RunnerMessage::OutOfBandwidth { .. } => (),
                RunnerMessage::Finished => (),
            }
        }
    })
    .await
    .expect("expected inactive messages for canceled downloads");

    assert_eq!(requeued_inactive, 1);
    assert!(
        !active_handles.contains(&requeued_handle),
        "requeued task remained active after cancel"
    );
    assert!(
        !active_handles.contains(&blocker_handle),
        "blocker task remained active after cancel"
    );
    assert!(
        active_handles.is_empty(),
        "all active entries should be cleared after cancel handling"
    );

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}
