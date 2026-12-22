//! What is saved about downloads and how they are restored.

use super::test_app;
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::{Message, restore_records, retain_download_records};
use crate::config::Config;
use crate::mega_client::tests::file_node;
use crate::session_persistence::{self, DownloadSessionRecord};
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
            },
            DownloadSessionRecord {
                source_url: "https://mega.nz/folder/retry#key".to_string(),
                node_handle: "retry-handle".to_string(),
                output_root: None,
                destination_dir: PathBuf::from("downloads/retry"),
                file_name: None,
                expected_size: 8_192,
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
fn close_snapshot_selects_persisted_and_queued_records() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let path = temp.path().join("download-session.json");
    session_persistence::save_to(
        &path,
        &[DownloadSessionRecord {
            source_url: "https://mega.nz/file/restore#key".to_string(),
            node_handle: "restore-handle".to_string(),
            output_root: None,
            destination_dir: PathBuf::from("downloads/restore"),
            file_name: None,
            expected_size: 8_192,
        }],
    )
    .expect("save persisted restore record");
    let records = HashMap::from([(
        "queued-handle".to_string(),
        DownloadSessionRecord {
            source_url: "https://mega.nz/file/queued#key".to_string(),
            node_handle: "queued-handle".to_string(),
            output_root: None,
            destination_dir: PathBuf::from("downloads/queued"),
            file_name: None,
            expected_size: 4_096,
        },
    )]);

    let selected = crate::app::snapshot_records(Path::new(&path), &records)
        .expect("select close snapshot records");
    let selected: HashMap<_, _> = selected
        .into_iter()
        .map(|record| (record.node_handle.clone(), record))
        .collect();

    assert_eq!(selected.len(), 2);
    assert_eq!(selected["restore-handle"].expected_size, 8_192);
    assert_eq!(
        selected["queued-handle"].source_url,
        "https://mega.nz/file/queued#key"
    );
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
