use crate::config::Config;
use crate::mega_client::tests::file_node;
use crate::session::{SessionEvent, TransferSession};
use crate::worker::tests::fake_driver::DriverAction;
use crate::worker::tests::{
    make_download, make_driver, next_message, wait_for_driver_calls, wait_for_paused,
};
use crate::worker::{Download, RunnerMessage, TransferOutcome};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn test_add_downloads_requires_runner_sender_before_mutating_state() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("missing-runner.bin", 1024, temp.path().to_path_buf());
    let mut session =
        TransferSession::new(make_driver(vec![DriverAction::Complete]), Config::default());

    let error = session
        .add_downloads(vec![download.clone()])
        .expect_err("queueing without a runner sender should fail");

    assert!(error.to_string().contains("runner sender not available"));
    assert!(session.transfers.is_empty());
    assert_eq!(session.pending_count(), 0);
    assert!(!session.transfers.contains_key(&download.node.handle));
}

#[tokio::test]
async fn test_session_append_keeps_single_active_session_until_all_transfers_finish() {
    let temp = TempDir::new().expect("temp dir");
    let first = make_download("first.bin", 1024, temp.path().to_path_buf());
    let second = make_download("second.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![DriverAction::Hang, DriverAction::Complete]);
    let (runner_sender, mut runner_receiver) = channel(64);

    let mut session = TransferSession::new(driver.clone(), Config::default());
    session.set_runner_sender(runner_sender);
    assert_eq!(
        session
            .add_downloads(vec![first.clone()])
            .expect("queue first"),
        1
    );
    assert!(session.is_running());
    assert!(session.transfers.contains_key(&first.node.handle));

    let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
    assert!(matches!(
        events.as_slice(),
        [SessionEvent::TransferActive(_)]
    ));
    assert_eq!(session.active_handles.len(), 1);
    assert_eq!(session.pending_count(), 0);

    assert_eq!(
        session
            .add_downloads(vec![second.clone()])
            .expect("queue second"),
        1
    );
    assert!(session.transfers.contains_key(&second.node.handle));
    assert_eq!(session.pending_count(), 1);

    first.stop.cancel();
    wait_for_driver_calls(&driver, 2).await;

    let mut saw_drained = false;
    timeout(Duration::from_secs(3), async {
        while !saw_drained {
            for event in session.handle_runner_message(next_message(&mut runner_receiver).await) {
                if matches!(event, SessionEvent::Drained) {
                    saw_drained = true;
                }
            }
        }
    })
    .await
    .expect("session drain timeout");

    assert!(session.transfers.is_empty());
    session.finish().await;
}

#[tokio::test]
async fn test_runner_finished_when_empty_emits_drained() {
    let mut session = TransferSession::new(make_driver(vec![]), Config::default());
    let (runner_sender, _runner_receiver) = channel(8);
    session.set_runner_sender(runner_sender);

    let events = session.handle_runner_message(RunnerMessage::Finished);
    assert!(matches!(events.as_slice(), [SessionEvent::Drained]));
}

#[tokio::test]
async fn test_runner_finished_when_transfers_remain_is_noop() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("pending.bin", 1024, temp.path().to_path_buf());
    let mut session =
        TransferSession::new(make_driver(vec![DriverAction::Complete]), Config::default());
    let (runner_sender, _runner_receiver) = channel(8);
    session.set_runner_sender(runner_sender);
    session
        .add_downloads(vec![download.clone()])
        .expect("queue download");

    let events = session.handle_runner_message(RunnerMessage::Finished);
    assert!(events.is_empty());
    assert!(session.transfers.contains_key(&download.node.handle));

    session.abort_background();
}

#[tokio::test]
async fn test_session_ignores_stale_runner_messages_from_old_session() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("fresh.bin", 1024, temp.path().to_path_buf());
    let mut session =
        TransferSession::new(make_driver(vec![DriverAction::Complete]), Config::default());
    let (runner_sender, _runner_receiver) = channel(8);
    session.set_runner_sender(runner_sender);
    session
        .add_downloads(vec![download.clone()])
        .expect("queue download");

    let stale_active = session.handle_runner_message(RunnerMessage::Active {
        session_id: 0,
        download: Box::new(download.clone()),
    });
    let stale_inactive = session.handle_runner_message(RunnerMessage::Inactive {
        session_id: 0,
        handle: download.node.handle.clone(),
        outcome: TransferOutcome::Completed,
    });
    let stale_error = session.handle_runner_message(RunnerMessage::Error {
        session_id: 0,
        error: "stale".to_string(),
    });

    assert!(stale_active.is_empty());
    assert!(stale_inactive.is_empty());
    assert!(stale_error.is_empty());
    assert!(session.transfers.contains_key(&download.node.handle));
    assert_eq!(session.pending_count(), 1);

    session.abort_background();
}

#[tokio::test]
async fn test_session_stays_alive_while_download_is_paused() {
    let temp = TempDir::new().expect("temp dir");
    let download = make_download("paused.bin", 1024, temp.path().to_path_buf());
    let driver = make_driver(vec![DriverAction::Pause, DriverAction::Complete]);
    let (runner_sender, mut runner_receiver) = channel(64);

    let mut session = TransferSession::new(driver, Config::default());
    session.set_runner_sender(runner_sender);
    session
        .add_downloads(vec![download.clone()])
        .expect("queue download");

    let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
    assert!(matches!(
        events.as_slice(),
        [SessionEvent::TransferActive(_)]
    ));
    wait_for_paused(&download).await;
    sleep(Duration::from_millis(100)).await;

    assert!(!session.transfers.is_empty());
    assert_eq!(session.active_handles.len(), 1);

    download.resume();

    let mut saw_drained = false;
    timeout(Duration::from_secs(3), async {
        while !saw_drained {
            for event in session.handle_runner_message(next_message(&mut runner_receiver).await) {
                if matches!(event, SessionEvent::Drained) {
                    saw_drained = true;
                }
            }
        }
    })
    .await
    .expect("session drain timeout");

    assert!(session.transfers.is_empty());
    session.finish().await;
}

#[tokio::test]
async fn test_pausing_before_queueing_keeps_restored_download_paused() {
    let temp = TempDir::new().expect("temp dir");
    let node = file_node("handle-restored-video.mkv", "restored-video.mkv", 2_097_152);
    let file = crate::MegaFile::new(node, temp.path().to_path_buf());
    tokio::fs::write(
        temp.path().join("restored-video.mkv.partial"),
        vec![0_u8; 524_288],
    )
    .await
    .expect("write durable partial");
    let download = Download::restore(&file, Path::new("downloads"))
        .await
        .expect("inspect restored download")
        .expect("final file must not exist");
    let driver = make_driver(vec![DriverAction::Complete]);
    let (runner_sender, mut runner_receiver) = channel(64);
    let mut session = TransferSession::new(driver.clone(), Config::default());
    session.set_runner_sender(runner_sender);

    assert_eq!(download.downloaded.load(Ordering::Relaxed), 524_288);
    #[cfg(feature = "gui")]
    assert_eq!(download.progress(), 0.25);

    session
        .add_downloads(vec![download.clone()])
        .expect("queue paused restored download");

    wait_for_paused(&download).await;
    sleep(Duration::from_millis(150)).await;
    assert!(download.is_paused());
    assert!(!session.transfers.is_empty());
    assert_eq!(session.active_handles.len(), 0);
    assert_eq!(session.pending_count(), 1);
    assert_eq!(driver.call_count(), 0);
    assert!(
        runner_receiver.try_recv().is_err(),
        "paused restored download became active before resume"
    );

    download.resume();

    let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
    assert!(matches!(
        events.as_slice(),
        [SessionEvent::TransferActive(_)]
    ));
    let events = session.handle_runner_message(next_message(&mut runner_receiver).await);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::Drained))
    );
    assert_eq!(driver.call_count(), 1);
    assert!(session.transfers.is_empty());
    session.finish().await;
}

#[tokio::test]
async fn test_session_out_of_bandwidth_pauses_tracked_downloads() {
    let temp = TempDir::new().expect("temp dir");
    let first = make_download("bandwidth-first.bin", 1024, temp.path().to_path_buf());
    let second = make_download("bandwidth-second.bin", 1024, temp.path().to_path_buf());
    let mut session = TransferSession::new(
        make_driver(vec![DriverAction::Hang, DriverAction::Hang]),
        Config::default(),
    );
    let (runner_sender, _runner_receiver) = channel(64);
    session.set_runner_sender(runner_sender);
    session
        .add_downloads(vec![first.clone(), second.clone()])
        .expect("queue downloads");

    // The worker pauses a transfer before it reports the limit.
    first.pause();
    let events = session.handle_runner_message(RunnerMessage::OutOfBandwidth {
        session_id: session.id,
        handle: first.node.handle.clone(),
        error: "MEGA is out of bandwidth".to_string(),
        retry_after: None,
    });

    assert!(matches!(
        events.as_slice(),
        [SessionEvent::OutOfBandwidth(error)] if error.contains("out of bandwidth")
    ));
    assert!(first.is_paused());
    assert!(second.is_paused());

    session.abort_background();
}
