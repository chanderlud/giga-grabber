//! Downloads through the real client and checks what happens when data is damaged.

use super::mega_server::{MegaServer, damaged, recording, recording_download};
use super::next_message;
use crate::config::Config;
use crate::worker::{Download, TransferOutcome};
use crate::{SessionEvent, TransferSession};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio::time::timeout;

async fn run(server: &MegaServer, download: Download) -> TransferOutcome {
    let (sender, mut receiver) = channel(64);
    let config = Config {
        max_retries: 2,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        ..Config::default()
    };
    let mut session = TransferSession::new(server.client(), config);
    session.set_runner_sender(sender);
    session.add_downloads([download]).expect("queue download");
    let outcome = timeout(Duration::from_secs(20), async {
        loop {
            for event in session.handle_runner_message(next_message(&mut receiver).await) {
                if let SessionEvent::TransferTerminal(_, outcome) = event {
                    return outcome;
                }
            }
        }
    })
    .await
    .expect("download did not end");
    session.finish().await;
    outcome
}

fn file_names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn intact_data_is_saved_and_replaces_an_unverified_copy() {
    let temp = TempDir::new().expect("temp dir");
    let contents = recording();
    std::fs::write(temp.path().join("concert.wav.unverified"), b"old copy").unwrap();
    let server = MegaServer::start(vec![contents.clone()], true).await;

    let outcome = run(&server, recording_download(temp.path(), &contents)).await;

    assert_eq!(outcome, TransferOutcome::Completed);
    assert_eq!(file_names(temp.path()), ["concert.wav"]);
    assert_eq!(
        std::fs::read(temp.path().join("concert.wav")).unwrap(),
        contents
    );
}

#[tokio::test]
async fn data_damaged_at_the_source_is_kept_as_unverified() {
    let temp = TempDir::new().expect("temp dir");
    let contents = recording();
    let server = MegaServer::start(vec![damaged(&contents)], true).await;

    let outcome = run(&server, recording_download(temp.path(), &contents)).await;

    let saved: PathBuf = temp.path().join("concert.wav.unverified");
    assert_eq!(outcome, TransferOutcome::Unverified(saved.clone()));
    assert_eq!(file_names(temp.path()), ["concert.wav.unverified"]);
    assert_eq!(std::fs::read(saved).unwrap(), damaged(&contents));
    assert_eq!(server.file_requests(), 1, "a fresh copy is not repeated");
}

#[tokio::test]
async fn a_damaged_partial_file_is_downloaded_again_from_the_start() {
    let contents = recording();
    // One partial stops in the middle and one already has its full length.
    for (partial_length, expected_requests) in [(2_621_440, 2), (contents.len(), 1)] {
        let temp = TempDir::new().expect("temp dir");
        std::fs::write(
            temp.path().join("concert.wav.partial"),
            &damaged(&contents)[..partial_length],
        )
        .unwrap();
        let server = MegaServer::start(vec![contents.clone()], true).await;

        let outcome = run(&server, recording_download(temp.path(), &contents)).await;

        assert_eq!(outcome, TransferOutcome::Completed);
        assert_eq!(file_names(temp.path()), ["concert.wav"]);
        assert_eq!(
            std::fs::read(temp.path().join("concert.wav")).unwrap(),
            contents
        );
        assert_eq!(server.file_requests(), expected_requests);
    }
}

#[tokio::test]
async fn a_file_that_never_matches_is_restarted_only_once() {
    let temp = TempDir::new().expect("temp dir");
    let contents = recording();
    std::fs::write(
        temp.path().join("concert.wav.partial"),
        &damaged(&contents)[..2_621_440],
    )
    .unwrap();
    let server = MegaServer::start(vec![damaged(&contents)], true).await;

    let outcome = run(&server, recording_download(temp.path(), &contents)).await;

    assert!(matches!(outcome, TransferOutcome::Unverified(_)));
    assert_eq!(server.file_requests(), 2);
}

#[tokio::test]
async fn resuming_works_when_the_server_sends_the_whole_file() {
    let temp = TempDir::new().expect("temp dir");
    let contents = recording();
    std::fs::write(
        temp.path().join("concert.wav.partial"),
        &contents[..2_621_440],
    )
    .unwrap();
    let server = MegaServer::start(vec![contents.clone()], false).await;

    let outcome = run(&server, recording_download(temp.path(), &contents)).await;

    assert_eq!(outcome, TransferOutcome::Completed);
    assert_eq!(
        std::fs::read(temp.path().join("concert.wav")).unwrap(),
        contents
    );
    assert_eq!(server.file_requests(), 1);
}
