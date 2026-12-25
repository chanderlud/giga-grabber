//! Failed and unverified downloads that wait for the user.

use super::{immediate_failure, run_until_drained, test_app};
use crate::app::Message;
use crate::app::screens::HomeMessage;
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::screens::home::tests::stopped_statuses;
use crate::worker::tests::mega_server::{MegaServer, damaged, recording, recording_download};

#[tokio::test]
async fn an_unverified_download_can_be_retried_until_it_matches() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let contents = recording();
    let bad = damaged(&contents);
    let server = MegaServer::start(vec![bad.clone(), bad, contents.clone()], true).await;
    let (mut app, mut receiver) = test_app(immediate_failure(), temp.path());
    app.mega = server.client();
    let unverified = temp.path().join("concert.wav.unverified");
    let status = format!(
        "Checksum mismatch. Saved as concert.wav.unverified in {}",
        temp.path().display()
    );
    let retry = || Message::Home(HomeMessage::RetryDownload("Rb3kQ1xT".to_string()));

    app.queue_downloads(vec![QueuedDownload {
        download: recording_download(temp.path(), &contents),
        source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
    }])
    .expect("queue download");
    run_until_drained(&mut app, &mut receiver).await;
    assert_eq!(stopped_statuses(&app.home), [("concert.wav", &*status)]);
    assert!(!app.home.has_active_downloads());
    assert!(unverified.exists());

    // The first retry gets the same bad data and the second one matches.
    let _ = app.update(retry());
    assert!(stopped_statuses(&app.home).is_empty());
    assert_eq!(
        app.download_records["Rb3kQ1xT"].source_url,
        "https://mega.nz/file/Rb3kQ1xT#key"
    );
    run_until_drained(&mut app, &mut receiver).await;
    assert_eq!(stopped_statuses(&app.home), [("concert.wav", &*status)]);

    let _ = app.update(retry());
    run_until_drained(&mut app, &mut receiver).await;
    assert!(stopped_statuses(&app.home).is_empty());
    assert!(!unverified.exists());
    assert_eq!(
        std::fs::read(temp.path().join("concert.wav")).unwrap(),
        contents
    );
    assert_eq!(server.file_requests(), 3);
}

#[tokio::test]
async fn a_failed_download_can_be_retried_or_dismissed() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let folder = temp.path().join("Live");
    std::fs::write(&folder, b"a file where the folder should go").expect("write blocker");
    let contents = recording();
    let server = MegaServer::start(vec![contents.clone()], true).await;
    let (mut app, mut receiver) = test_app(immediate_failure(), temp.path());
    app.mega = server.client();
    let queued = QueuedDownload {
        download: recording_download(&folder, &contents),
        source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
    };

    app.queue_downloads(vec![queued.clone()]).expect("queue");
    run_until_drained(&mut app, &mut receiver).await;
    let [(name, status)] = stopped_statuses(&app.home)[..] else {
        panic!("expected one row, got {:?}", stopped_statuses(&app.home));
    };
    assert_eq!(name, "concert.wav");
    assert!(status.starts_with("Failed: Cannot save to "), "{status}");

    // A retry that cannot start keeps its row.
    let sender = app.runner_sender.take();
    let _ = app.update(Message::Home(HomeMessage::RetryDownload(
        "Rb3kQ1xT".to_string(),
    )));
    assert!(app.error_modal.take().is_some());
    assert_eq!(stopped_statuses(&app.home).len(), 1);
    app.runner_sender = sender;

    // Importing the same file again replaces the row.
    app.queue_downloads(vec![QueuedDownload {
        download: queued.download.retry(),
        source_url: queued.source_url,
    }])
    .expect("queue again");
    assert!(stopped_statuses(&app.home).is_empty());
    run_until_drained(&mut app, &mut receiver).await;

    let _ = app.update(Message::Home(HomeMessage::DismissDownload(
        "Rb3kQ1xT".to_string(),
    )));
    assert!(stopped_statuses(&app.home).is_empty());

    std::fs::remove_file(&folder).expect("remove blocker");
    app.queue_downloads(vec![QueuedDownload {
        download: recording_download(&folder, &contents),
        source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
    }])
    .expect("queue after dismissing");
    run_until_drained(&mut app, &mut receiver).await;
    assert!(stopped_statuses(&app.home).is_empty());
    assert_eq!(std::fs::read(folder.join("concert.wav")).unwrap(), contents);
}
