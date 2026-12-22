//! Applies new network settings while transfers are running, paused or waiting.

use crate::config::Config;
use crate::session::{SessionEvent, TransferSession};
use crate::worker::RunnerMessage;
use crate::worker::tests::fake_driver::{DriverAction, FakeDriver};
use crate::worker::tests::{
    make_download, make_driver, next_message, wait_for_driver_calls, wait_for_paused,
};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio::time::timeout;

async fn drain_errors(
    session: &mut TransferSession<FakeDriver>,
    receiver: &mut tokio::sync::mpsc::Receiver<RunnerMessage>,
) -> Vec<String> {
    timeout(Duration::from_secs(5), async {
        let mut errors = Vec::new();
        while !session.transfers.is_empty() {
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
    assert_eq!(session.active_handles.len(), 1);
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
