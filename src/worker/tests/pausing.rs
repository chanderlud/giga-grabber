use super::fake_driver::DriverAction;
use super::{make_download, make_driver, next_message, wait_for_inactive, wait_for_paused};
use crate::config::Config;
use crate::worker::{RunnerMessage, WorkerPool, spawn_workers};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn test_pause_and_resume() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("pause-resume.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![DriverAction::Pause, DriverAction::Complete]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(64);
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
    assert!(download.is_paused());

    download.resume();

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
async fn test_download_paused_before_enqueue_waits_for_explicit_resume() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("restored-paused.bin", 1024, temp.path().to_path_buf());
    download.pause();
    let driver = make_driver(vec![DriverAction::Complete]);
    let (download_sender, download_receiver) = kanal::unbounded_async();
    let (message_sender, mut message_receiver) = channel(32);
    let cancel = CancellationToken::new();
    let workers = spawn_workers(
        WorkerPool::new(driver.clone(), Arc::new(Config::default())),
        download_receiver,
        download_sender.clone(),
        (message_sender, 0),
        cancel.clone(),
        1,
    );

    download_sender
        .send(download.clone())
        .await
        .expect("enqueue paused restored download");

    wait_for_paused(&download).await;
    sleep(Duration::from_millis(150)).await;
    assert_eq!(driver.call_count(), 0, "paused download invoked driver");
    assert!(
        message_receiver.try_recv().is_err(),
        "paused download became active before resume"
    );

    download.resume();

    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Active { .. }
    ));
    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Inactive { .. }
    ));
    assert_eq!(driver.call_count(), 1);

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_quick_pause_then_single_resume_requeues_and_completes() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("quick-pause-resume.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![
        DriverAction::PauseThenQuickResume,
        DriverAction::Complete,
    ]);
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
        .send(download)
        .await
        .expect("enqueue download");

    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Active { .. }
    ));
    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Active { .. }
    ));
    assert!(matches!(
        next_message(&mut message_receiver).await,
        RunnerMessage::Inactive { .. }
    ));
    assert_eq!(driver.call_count(), 2);

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}

#[tokio::test]
async fn test_pause_resume_race_no_lost_wakeup() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("race.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![DriverAction::Pause, DriverAction::Complete]);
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
        1,
    );

    let stop_racer = Arc::new(AtomicBool::new(false));
    let race_download = download.clone();
    let stop_racer_clone = stop_racer.clone();
    let racer = tokio::spawn(async move {
        while !stop_racer_clone.load(Ordering::Relaxed) {
            race_download.pause();
            race_download.resume();
            tokio::task::yield_now().await;
        }
        // Ensure we do not leave the worker parked in Paused.
        race_download.resume();
    });

    download_sender
        .send(download)
        .await
        .expect("enqueue download");
    wait_for_inactive(&mut message_receiver, 1).await;
    stop_racer.store(true, Ordering::Relaxed);
    racer.await.expect("racer join");

    cancel.cancel();
    for worker in workers {
        worker.await.expect("worker join").expect("worker result");
    }
}
