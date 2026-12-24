use super::fake_driver::DriverAction;
use super::{make_download, make_driver, next_message, wait_for_inactive};
use crate::MegaFile;
use crate::config::Config;
use crate::mega_client::tests::file_node;
use crate::worker::{Download, RunnerMessage, WorkerPool, spawn_workers};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn test_single_download_completes() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("single.bin", 1024, temp.path().to_path_buf());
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
        .send(download.clone())
        .await
        .expect("enqueue download");

    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Active { .. }
    ));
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
async fn test_download_already_complete() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("already.bin", 2048, temp.path().to_path_buf());
    let file_path = download.file_path.join(&download.node.name);
    tokio::fs::create_dir_all(&download.file_path)
        .await
        .expect("create dir");
    tokio::fs::write(&file_path, b"done")
        .await
        .expect("create existing file");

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
        RunnerMessage::Inactive { .. }
    ));
    assert_eq!(driver.call_count(), 0);

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_restore_uses_bounded_partial_length_and_ignores_final_file() {
    let temp = TempDir::new().expect("temp dir");
    let node = file_node("restore-handle", "archive.bin", 1_000);
    let file = MegaFile::new(node, temp.path().to_path_buf());
    let partial_path = temp.path().join("archive.bin.partial");
    tokio::fs::write(&partial_path, vec![0_u8; 1_200])
        .await
        .expect("write oversized partial");

    let restored = Download::restore(&file, Path::new("downloads"))
        .await
        .expect("inspect partial")
        .expect("final file must not exist");

    assert!(restored.is_paused());
    assert_eq!(restored.downloaded.load(Ordering::Relaxed), 1_000);
    #[cfg(feature = "gui")]
    assert_eq!(restored.progress(), 1.0);

    tokio::fs::write(temp.path().join("archive.bin"), b"complete")
        .await
        .expect("write final file");
    assert!(
        Download::restore(&file, Path::new("downloads"))
            .await
            .expect("inspect final file")
            .is_none()
    );
}

#[tokio::test]
async fn test_concurrency_semaphore_limits() {
    let temp = TempDir::new().expect("temp dir");
    let driver = make_driver(vec![
        DriverAction::Complete,
        DriverAction::Complete,
        DriverAction::Complete,
        DriverAction::Complete,
        DriverAction::Complete,
    ]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(128);
    let cancel = CancellationToken::new();

    let config = Config {
        concurrency_budget: 10,
        ..Default::default()
    };
    let workers = spawn_workers(
        WorkerPool::new(driver, Arc::new(config)),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        2,
    );

    for i in 0..5 {
        let d = make_download(
            &format!("weighted-{i}.bin"),
            200 * 1024 * 1024,
            temp.path().to_path_buf(),
        );
        download_sender.send(d).await.expect("enqueue download");
    }

    let mut active_count = 0usize;
    let mut max_active = 0usize;
    let mut inactive_count = 0usize;
    while inactive_count < 5 {
        match next_message(&mut message_receiver).await {
            RunnerMessage::Active { .. } => {
                active_count += 1;
                max_active = max_active.max(active_count);
            }
            RunnerMessage::Inactive { .. } => {
                active_count = active_count.saturating_sub(1);
                inactive_count += 1;
            }
            RunnerMessage::Error { .. } | RunnerMessage::OutOfBandwidth { .. } => (),
            RunnerMessage::Finished => (),
        }
    }
    assert_eq!(max_active, 1);

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_multiple_workers_drain_queue() {
    let temp = TempDir::new().expect("temp dir");
    let driver = make_driver(vec![
        DriverAction::Complete,
        DriverAction::Complete,
        DriverAction::Complete,
        DriverAction::Complete,
        DriverAction::Complete,
        DriverAction::Complete,
    ]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(128);
    let cancel = CancellationToken::new();
    let config = Arc::new(Config::default());

    let workers = spawn_workers(
        WorkerPool::new(driver, config),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        3,
    );

    for i in 0..6 {
        let d = make_download(&format!("drain-{i}.bin"), 1024, temp.path().to_path_buf());
        download_sender.send(d).await.expect("enqueue download");
    }

    wait_for_inactive(&mut message_receiver, 6).await;

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_global_cancel_stops_all_workers() {
    let temp = TempDir::new().expect("temp dir");
    let driver = make_driver(vec![
        DriverAction::Hang,
        DriverAction::Hang,
        DriverAction::Hang,
    ]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, _message_receiver) = channel(64);
    let cancel = CancellationToken::new();
    let config = Arc::new(Config::default());

    let workers = spawn_workers(
        WorkerPool::new(driver, config),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        2,
    );

    for i in 0..3 {
        let d = make_download(
            &format!("global-cancel-{i}.bin"),
            1024,
            temp.path().to_path_buf(),
        );
        download_sender.send(d).await.expect("enqueue download");
    }

    sleep(Duration::from_millis(150)).await;
    cancel.cancel();

    for worker in workers {
        timeout(Duration::from_secs(3), worker)
            .await
            .expect("worker join timeout")
            .expect("worker join panic")
            .expect("worker result");
    }
}
