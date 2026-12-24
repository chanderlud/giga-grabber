//! Checks that every accepted download ends with exactly one outcome.

use crate::MegaFile;
use crate::config::Config;
use crate::mega_client::tests::file_node;
use crate::session::{SessionEvent, TransferSession};
use crate::worker::tests::fake_driver::{DriverAction, FakeDriver};
use crate::worker::tests::{make_download, next_message, wait_for_driver_calls};
use crate::worker::{Download, RunnerMessage, TransferOutcome};
use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::{Receiver, channel};
use tokio::time::timeout;

fn start_session(
    actions: Vec<DriverAction>,
    config: Config,
) -> (
    TransferSession<FakeDriver>,
    FakeDriver,
    Receiver<RunnerMessage>,
) {
    let driver = FakeDriver::new(VecDeque::from(actions));
    let (sender, receiver) = channel(64);
    let mut session = TransferSession::new(driver.clone(), config);
    session.set_runner_sender(sender);
    (session, driver, receiver)
}

fn immediate_retries(max_retries: u32) -> Config {
    Config {
        max_retries,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        ..Config::default()
    }
}

/// Runs the session until it drains and returns each file name with its outcome.
async fn outcomes(
    session: &mut TransferSession<FakeDriver>,
    receiver: &mut Receiver<RunnerMessage>,
) -> Vec<(String, TransferOutcome)> {
    let mut outcomes = Vec::new();
    timeout(Duration::from_secs(5), async {
        loop {
            for event in session.handle_runner_message(next_message(receiver).await) {
                match event {
                    SessionEvent::TransferTerminal(download, outcome) => {
                        outcomes.push((download.node.name.clone(), outcome));
                    }
                    SessionEvent::Drained => return,
                    _ => (),
                }
            }
        }
    })
    .await
    .expect("session did not drain");
    outcomes
}

#[tokio::test]
async fn a_blocked_folder_fails_its_download_and_lets_others_finish() {
    let temp = TempDir::new().expect("temp dir");
    let blocker = temp.path().join("Season 1");
    std::fs::write(&blocker, b"a file where the folder should go").expect("write blocker");
    let blocked = make_download("episode.mkv", 4, blocker);
    let ordinary = make_download("poster.jpg", 4, temp.path().to_path_buf());
    let (mut session, driver, mut receiver) = start_session(vec![], immediate_retries(2));

    session.add_downloads([blocked, ordinary]).expect("queue");
    let mut outcomes = outcomes(&mut session, &mut receiver).await;
    session.finish().await;

    outcomes.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(
        outcomes[1],
        ("poster.jpg".to_string(), TransferOutcome::Completed)
    );
    let (name, TransferOutcome::Failed(reason)) = &outcomes[0] else {
        panic!("expected a failure, got {:?}", outcomes[0]);
    };
    assert_eq!(name, "episode.mkv");
    assert!(reason.starts_with("Cannot save to "), "{reason}");
    assert!(reason.contains("Season 1"), "{reason}");
    assert_eq!(driver.call_count(), 1, "only the ordinary file downloads");
}

#[tokio::test]
async fn a_folder_in_place_of_the_file_is_not_a_finished_download() {
    let temp = TempDir::new().expect("temp dir");
    std::fs::create_dir(temp.path().join("Course")).expect("create folder");
    let download = make_download("Course", 4, temp.path().to_path_buf());
    let (mut session, driver, mut receiver) = start_session(vec![], immediate_retries(1));

    session.add_downloads([download]).expect("queue");
    let outcomes = outcomes(&mut session, &mut receiver).await;
    session.finish().await;

    let [(_, TransferOutcome::Failed(reason))] = outcomes.as_slice() else {
        panic!("expected a failure, got {outcomes:?}");
    };
    assert!(
        reason.contains("a folder named Course is in the way"),
        "{reason}"
    );
    assert_eq!(driver.call_count(), 0);
}

#[tokio::test]
async fn a_download_recovers_when_its_folder_becomes_available() {
    let temp = TempDir::new().expect("temp dir");
    let folder = temp.path().join("Season 1");
    std::fs::write(&folder, b"blocker").expect("write blocker");
    let download = make_download("episode.mkv", 4, folder.clone());
    let config = Config {
        max_retries: 1_000_000,
        ..immediate_retries(0)
    };
    let (mut session, _driver, mut receiver) = start_session(vec![], config);

    session.add_downloads([download]).expect("queue");
    let events = session.handle_runner_message(next_message(&mut receiver).await);
    assert!(matches!(events.as_slice(), [SessionEvent::Error(_)]));
    std::fs::remove_file(&folder).expect("remove blocker");
    let outcomes = outcomes(&mut session, &mut receiver).await;
    session.finish().await;

    assert_eq!(
        outcomes,
        [("episode.mkv".to_string(), TransferOutcome::Completed)]
    );
    assert_eq!(std::fs::read(folder.join("episode.mkv")).unwrap(), b"fake");
}

#[tokio::test]
async fn cancelling_a_restored_paused_download_ends_the_session() {
    let temp = TempDir::new().expect("temp dir");
    let file = MegaFile::new(
        file_node("f7Kd02Qa", "interview.wav", 2_097_152),
        temp.path().to_path_buf(),
    );
    let download = Download::restore(&file, Path::new("downloads"))
        .await
        .expect("inspect restored download")
        .expect("final file must not exist");
    let (mut session, driver, mut receiver) = start_session(vec![], Config::default());

    session.add_downloads([download.clone()]).expect("queue");
    download.cancel();
    let outcomes = outcomes(&mut session, &mut receiver).await;
    session.finish().await;

    assert_eq!(
        outcomes,
        [("interview.wav".to_string(), TransferOutcome::Cancelled)]
    );
    assert_eq!(driver.call_count(), 0);
}

#[tokio::test]
async fn cancelling_a_download_that_waits_for_capacity_reports_it() {
    let temp = TempDir::new().expect("temp dir");
    let waiting_folder = temp.path().join("waiting");
    let running = make_download("running.iso", 4, temp.path().to_path_buf());
    let waiting = make_download("waiting.iso", 4, waiting_folder.clone());
    let config = Config {
        max_workers: 2,
        concurrency_budget: 1,
        ..Config::default()
    };
    let (mut session, driver, mut receiver) = start_session(vec![DriverAction::Hang], config);

    session
        .add_downloads([running.clone()])
        .expect("queue first");
    wait_for_driver_calls(&driver, 1).await;
    session
        .add_downloads([waiting.clone()])
        .expect("queue second");
    // The worker creates the folder just before it waits for capacity.
    timeout(Duration::from_secs(5), async {
        while !waiting_folder.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("second download never reached a worker");
    waiting.cancel();
    running.cancel();
    let mut outcomes = outcomes(&mut session, &mut receiver).await;
    session.finish().await;

    outcomes.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(
        outcomes,
        [
            ("running.iso".to_string(), TransferOutcome::Cancelled),
            ("waiting.iso".to_string(), TransferOutcome::Cancelled),
        ]
    );
}

#[tokio::test]
async fn a_failed_download_keeps_the_reason_for_its_last_attempt() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("dataset.csv", 4, temp.path().to_path_buf());
    let actions = vec![
        DriverAction::Fail("connection reset".to_string()),
        DriverAction::Fail("MEGA download API error code -9".to_string()),
    ];
    let (mut session, _driver, mut receiver) = start_session(actions, immediate_retries(2));

    session.add_downloads([download]).expect("queue");
    let outcomes = outcomes(&mut session, &mut receiver).await;
    session.finish().await;

    assert_eq!(
        outcomes,
        [(
            "dataset.csv".to_string(),
            TransferOutcome::Failed("MEGA download API error code -9".to_string())
        )]
    );
}
