//! What is saved about downloads and how they are restored.

use super::{immediate_failure, run_until_drained, test_app};
use crate::app::screens::HomeMessage;
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::screens::home::tests::stopped_statuses;
use crate::app::{App, Message, restore_downloads, restore_records, retain_download_records};
use crate::config::Config;
use crate::mega_client::tests::file_node;
use crate::session_persistence::{self, DownloadSessionRecord, StopReason};
use crate::worker::tests::mega_server::{MegaServer, damaged, recording, recording_download};
use crate::worker::tests::share_server::{ShareServer, link};
use crate::{Download, MegaFile};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

#[tokio::test]
async fn accepted_downloads_keep_the_details_needed_to_restore_them() {
    // A blocked parent folder keeps the workers from reaching MEGA.
    let temp = tempfile::TempDir::new().expect("temp dir");
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"").expect("write blocker");
    let folder = blocker.join("courses/rust");
    let queued = |handle: &str, share: &str| QueuedDownload {
        download: Download::new(
            &MegaFile::new(
                file_node(handle, "example-video.mkv", 2_097_152),
                folder.clone(),
            ),
            Path::new("downloads"),
        ),
        source_url: format!("https://mega.nz/folder/{share}#trusted-key"),
    };
    let (mut app, _receiver) = test_app(Config::default());

    let accepted = app
        .queue_downloads(vec![queued("A1b2C3", "AbCdEf"), queued("D4e5F6", "GhIjKl")])
        .expect("queue downloads");
    let repeated = app
        .queue_downloads(vec![queued("A1b2C3", "Another")])
        .expect("queue the same file again");
    app.session.take().unwrap().abort_background();

    assert_eq!(accepted.len(), 2);
    assert!(repeated.is_empty());
    let record = &app.download_records["A1b2C3"];
    assert_eq!(
        record.source_url,
        "https://mega.nz/folder/AbCdEf#trusted-key"
    );
    assert_eq!(record.node_handle, "A1b2C3");
    assert_eq!(record.destination_dir, folder);
    assert_eq!(record.file_name.as_deref(), Some("example-video.mkv"));
    assert_eq!(record.expected_size, 2_097_152);
    assert_eq!(
        app.download_records["D4e5F6"].file_name.as_deref(),
        Some("example-video (1).mkv"),
        "the record must hold the name chosen by the session"
    );
}

#[test]
fn failed_restore_records_survive_without_replacing_queued_records() {
    let mut records = HashMap::from([(
        "active-handle".to_string(),
        DownloadSessionRecord {
            source_url: "https://mega.nz/file/active#key".to_string(),
            node_handle: "active-handle".to_string(),
            output_root: None,
            destination_dir: PathBuf::from("downloads/active"),
            file_name: None,
            expected_size: 4_096,
            stopped: None,
        },
    )]);

    retain_download_records(
        &mut records,
        vec![
            DownloadSessionRecord {
                source_url: "https://mega.nz/file/stale#key".to_string(),
                node_handle: "active-handle".to_string(),
                output_root: None,
                destination_dir: PathBuf::from("downloads/stale"),
                file_name: None,
                expected_size: 4_096,
                stopped: None,
            },
            DownloadSessionRecord {
                source_url: "https://mega.nz/folder/retry#key".to_string(),
                node_handle: "retry-handle".to_string(),
                output_root: None,
                destination_dir: PathBuf::from("downloads/retry"),
                file_name: None,
                expected_size: 8_192,
                stopped: None,
            },
        ],
    );

    assert_eq!(records.len(), 2);
    assert_eq!(
        records["active-handle"].source_url,
        "https://mega.nz/file/active#key"
    );
    assert_eq!(
        records["retry-handle"].source_url,
        "https://mega.nz/folder/retry#key"
    );
}

#[test]
fn closing_keeps_saved_downloads_only_while_they_are_still_being_restored() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let record = |handle: &str| DownloadSessionRecord {
        source_url: format!("https://mega.nz/file/{handle}#key"),
        node_handle: handle.to_string(),
        output_root: None,
        destination_dir: PathBuf::from("Live"),
        file_name: None,
        expected_size: 8_192,
        stopped: None,
    };
    let (mut app, _receiver) = test_app(Config::default());
    app.session_file = temp.path().join("download-session.json");
    session_persistence::store(&app.session_file, &[record("saved")]).expect("save session");
    app.download_records
        .insert("queued".to_string(), record("queued"));
    let handles = |app: &App| {
        let records = app.records_to_save().expect("select records");
        let mut handles: Vec<_> = records.into_iter().map(|r| r.node_handle).collect();
        handles.sort();
        handles
    };

    app.restore_pending = true;
    assert_eq!(handles(&app), ["queued", "saved"]);
    // Afterwards the app knows every download, so cancelled ones stay gone.
    app.restore_pending = false;
    assert_eq!(handles(&app), ["queued"]);
}

#[tokio::test]
async fn accepted_restored_download_is_visible_with_seeded_progress() {
    use crate::app::RestoredDownloads;

    let file = MegaFile::new(
        file_node("restored-handle", "restored.bin", 1_024),
        PathBuf::from("saved"),
    );
    let download = Download::new(&file, Path::new("downloads"));
    download.set_downloaded(256);
    download.pause();
    let (mut app, _receiver) = test_app(Config::default());

    let _ = app.update(Message::RestoreFinished(Ok(RestoredDownloads {
        downloads: vec![QueuedDownload {
            download,
            source_url: "https://mega.nz/file/restored#key".to_string(),
        }],
        stopped: Vec::new(),
        retained_records: Vec::new(),
        errors: Vec::new(),
    })));
    app.session.take().unwrap().abort_background();

    let visible = &app.home.active_downloads()["restored-handle"];
    assert!(visible.is_paused());
    assert_eq!(visible.downloaded.load(Ordering::Relaxed), 256);
    assert_eq!(visible.progress(), 0.25);
}

#[tokio::test]
async fn saved_downloads_are_restored_in_the_folder_they_were_started_in() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let server = ShareServer::start(&[
        ("root", "outside", "Live", None),
        ("intro", "root", "intro.txt", Some("opening words")),
        ("outro", "root", "outro.txt", Some("closing words")),
    ])
    .await;
    std::fs::create_dir_all(temp.path().join("Live")).unwrap();
    std::fs::write(temp.path().join("Live/intro.txt.partial"), "opening").unwrap();
    let record = |handle: &str, output_root| DownloadSessionRecord {
        source_url: link(""),
        node_handle: handle.to_string(),
        output_root,
        destination_dir: PathBuf::from("Live"),
        file_name: None,
        expected_size: 13,
        stopped: None,
    };

    let restored = restore_records(
        &server.client(),
        vec![
            record("intro", Some(temp.path().to_path_buf())),
            // Written by 1.4.4, which only knew the default folder.
            record("outro", None),
        ],
    )
    .await
    .expect("restore downloads");

    assert!(restored.errors.is_empty(), "{:?}", restored.errors);
    let download = |handle: &str| {
        let mut downloads = restored.downloads.iter().map(|queued| &queued.download);
        downloads
            .find(|download| download.node.handle == handle)
            .expect("restored download")
    };
    let intro = download("intro");
    assert_eq!(intro.final_path(), temp.path().join("Live/intro.txt"));
    assert_eq!(intro.downloaded.load(Ordering::Relaxed), 7);
    assert_eq!(
        download("outro").final_path(),
        Path::new("downloads/Live/outro.txt")
    );
}

#[tokio::test]
async fn failed_downloads_are_saved_when_a_session_ends() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let contents = recording();
    let server = MegaServer::start(vec![damaged(&contents)], true).await;
    let (mut app, mut receiver) = test_app(immediate_failure());
    app.mega = server.client();
    app.persist_download_sessions = true;
    app.session_file = temp.path().join("download-session.json");
    let output = temp.path().join("music");

    app.queue_downloads(vec![QueuedDownload {
        download: recording_download(&output, &contents),
        source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
    }])
    .expect("queue download");
    run_until_drained(&mut app, &mut receiver).await;

    let saved = session_persistence::load_from(&app.session_file).expect("load session");
    let [record] = saved.as_slice() else {
        panic!("expected one record, got {saved:?}");
    };
    assert_eq!(record.source_url, "https://mega.nz/file/Rb3kQ1xT#key");
    let unverified = output.join("concert.wav.unverified");
    assert_eq!(record.stopped, Some(StopReason::Unverified(unverified)));

    let _ = app.update(Message::Home(HomeMessage::DismissDownload(
        "Rb3kQ1xT".to_string(),
    )));
    assert!(app.records_to_save().expect("select records").is_empty());
}

#[tokio::test]
async fn stopped_downloads_return_after_a_restart_and_can_all_be_retried() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let server = ShareServer::start(&[
        ("root", "outside", "Live", None),
        ("failed", "root", "failed.txt", Some("first set")),
        ("damaged", "root", "damaged.txt", Some("encore")),
        ("paused", "root", "paused.txt", Some("interview")),
        ("finished", "root", "finished.txt", Some("credits")),
    ])
    .await;
    let output = temp.path().join("music");
    std::fs::create_dir_all(output.join("Live")).unwrap();
    std::fs::write(output.join("Live/finished.txt"), "credits").unwrap();
    let record = |handle: &str, size, stopped| DownloadSessionRecord {
        source_url: link(""),
        node_handle: handle.to_string(),
        output_root: Some(output.clone()),
        destination_dir: PathBuf::from("Live"),
        file_name: None,
        expected_size: size,
        stopped,
    };
    let (mut app, mut receiver) = test_app(Config::default());
    app.mega = server.client();
    app.persist_download_sessions = true;
    app.session_file = temp.path().join("download-session.json");
    // The unverified copy itself has been deleted since the last run.
    let missing_copy = output.join("Live/damaged.txt.unverified");
    session_persistence::store(
        &app.session_file,
        &[
            record(
                "failed",
                9,
                Some(StopReason::Failed("connection reset".to_string())),
            ),
            record("damaged", 6, Some(StopReason::Unverified(missing_copy))),
            record("paused", 9, None),
            record(
                "finished",
                7,
                Some(StopReason::Failed("timed out".to_string())),
            ),
        ],
    )
    .expect("save session");

    let restored = restore_downloads(server.client(), app.session_file.clone()).await;
    let _ = app.update(Message::RestoreFinished(restored));

    let mut statuses = stopped_statuses(&app.home);
    statuses.sort();
    assert_eq!(statuses.len(), 2, "{statuses:?}");
    assert!(
        statuses[0]
            .1
            .starts_with("Checksum mismatch. Saved as damaged.txt.unverified")
    );
    assert_eq!(statuses[1], ("failed.txt", "Failed: connection reset"));
    assert!(app.home.active_downloads()["paused"].is_paused());
    assert_eq!(app.records_to_save().expect("select records").len(), 3);

    let _ = app.update(Message::Home(HomeMessage::RetryDownloads));
    assert!(stopped_statuses(&app.home).is_empty());
    let _ = app.update(Message::Home(HomeMessage::ResumeDownloads));
    run_until_drained(&mut app, &mut receiver).await;

    for (name, contents) in [
        ("failed.txt", "first set"),
        ("damaged.txt", "encore"),
        ("paused.txt", "interview"),
    ] {
        let saved = std::fs::read_to_string(output.join("Live").join(name));
        assert_eq!(saved.expect(name), contents);
    }
    assert!(!app.session_file.exists(), "nothing is left to save");
}

#[test]
fn closing_before_the_restore_begins_keeps_the_saved_session() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let app = App::from_config(
        Config {
            persist_download_sessions: true,
            ..Config::default()
        },
        temp.path(),
        None,
    );
    let saved = DownloadSessionRecord {
        source_url: "https://mega.nz/file/saved#key".to_string(),
        node_handle: "saved".to_string(),
        output_root: None,
        destination_dir: PathBuf::from("Live"),
        file_name: None,
        expected_size: 8_192,
        stopped: None,
    };
    session_persistence::store(&app.session_file, std::slice::from_ref(&saved)).expect("save");

    // The window closes before the runner is ready, so nothing was restored.
    assert!(app.runner_sender.is_none());
    assert_eq!(app.records_to_save().expect("select records"), [saved]);
}

#[tokio::test]
async fn blocked_destinations_do_not_hide_saved_downloads() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let server = ShareServer::start(&[
        ("root", "outside", "Live", None),
        ("folder", "root", "intro.txt", Some("opening words")),
        ("parent", "root", "encore.txt", Some("closing words")),
        ("unfinished", "root", "speech.txt", Some("spoken words!")),
        ("ordinary", "root", "outro.txt", Some("parting words")),
    ])
    .await;
    let music = temp.path().join("music");
    // One file name is taken by a folder, and one download folder is a file.
    std::fs::create_dir_all(music.join("Live/intro.txt")).unwrap();
    let blocked = temp.path().join("blocked");
    std::fs::write(&blocked, b"not a folder").unwrap();
    // Windows reports a folder like the one above as missing, but no system
    // can look up a path with a NUL character.
    let unreadable = temp.path().join("unreadable\0");
    let failed = Some(StopReason::Failed("Cannot save".to_string()));
    let record = |handle: &str, output_root: &Path, stopped| DownloadSessionRecord {
        source_url: link(""),
        node_handle: handle.to_string(),
        output_root: Some(output_root.to_path_buf()),
        destination_dir: PathBuf::from("Live"),
        file_name: None,
        expected_size: 13,
        stopped,
    };

    let restored = restore_records(
        &server.client(),
        vec![
            record("folder", &music, failed.clone()),
            record("parent", &blocked, failed),
            record("unfinished", &unreadable, None),
            record("ordinary", &music, None),
        ],
    )
    .await
    .expect("restore downloads");

    let handles = |downloads: Vec<&QueuedDownload>| {
        let mut handles: Vec<_> = downloads
            .iter()
            .map(|queued| queued.download.node.handle.clone())
            .collect();
        handles.sort();
        handles
    };
    let stopped = restored.stopped.iter().map(|(queued, _)| queued).collect();
    assert_eq!(handles(stopped), ["folder", "parent"]);
    assert_eq!(handles(restored.downloads.iter().collect()), ["ordinary"]);
    // The one that cannot be inspected is reported and tried again next time.
    assert_eq!(restored.errors.len(), 1, "{:?}", restored.errors);
    assert!(
        restored.errors[0].contains("speech.txt"),
        "{:?}",
        restored.errors
    );
    assert_eq!(restored.retained_records.len(), 1);
    assert_eq!(restored.retained_records[0].node_handle, "unfinished");
}
