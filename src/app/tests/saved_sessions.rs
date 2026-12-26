//! What is saved about downloads and how they are restored.

use super::{immediate_failure, run_task, run_until_drained, send, test_app};
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::screens::home::tests::stopped_statuses;
use crate::app::screens::{HomeMessage, SettingsMessage};
use crate::app::{App, Message, restore_records};
use crate::client::tests::file_node;
use crate::config::Config;
use crate::session::persistence::{self, DownloadSessionRecord, SESSION_FILE, StopReason};
use crate::worker::tests::mega_server::{
    MegaServer, damaged, encrypt_ctr_zero_key, recording, recording_download,
};
use crate::worker::tests::share_server::{ShareServer, link};
use crate::worker::tests::system_downloads::{FakeSystem, wait_until};
use crate::{Download, MegaFile};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Handles in the session file, sorted.
fn saved_handles(app: &App) -> Vec<String> {
    let records = persistence::load_from(&app.session_file).expect("load session");
    let mut handles: Vec<_> = records.into_iter().map(|r| r.node_handle).collect();
    handles.sort();
    handles
}

/// A download that stays in the queue because the user paused it.
fn paused(handle: &str, folder: &Path) -> QueuedDownload {
    let file = MegaFile::new(
        file_node(handle, format!("{handle}.txt"), 13),
        PathBuf::from("Live"),
    );
    let download = Download::new(&file, folder);
    download.pause();
    QueuedDownload {
        download,
        source_url: link(""),
    }
}

fn unfinished_record(handle: &str, folder: &Path) -> DownloadSessionRecord {
    DownloadSessionRecord {
        source_url: link(""),
        node_handle: handle.to_string(),
        output_root: Some(folder.to_path_buf()),
        destination_dir: PathBuf::from("Live"),
        file_name: Some(format!("{handle}.txt")),
        expected_size: 13,
        stopped: None,
    }
}

#[tokio::test]
async fn unfinished_downloads_return_after_a_crash() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let server = ShareServer::start(&[
        ("root", "outside", "Live", None),
        ("intro", "root", "intro.txt", Some("opening words")),
        ("outro", "root", "outro.txt", Some("closing words")),
    ])
    .await;
    let music = temp.path().join("music");
    let (mut app, _receiver) = test_app(Config::default(), temp.path());
    app.queue_downloads(vec![paused("intro", &music), paused("outro", &music)])
        .expect("queue downloads");
    send(&mut app, Message::Refresh).await;
    // The app ends here without a close request.
    drop(app);

    let (mut app, _receiver) = test_app(Config::default(), temp.path());
    app.mega = server.client();
    let sender = app.runner_sender.clone().unwrap();
    send(&mut app, Message::RunnerReady(sender)).await;

    let restored = app.home.active_downloads();
    assert_eq!(restored.len(), 2);
    assert!(restored["intro"].is_paused());
    assert_eq!(restored["outro"].final_path(), music.join("Live/outro.txt"));
    app.session.take().unwrap().abort_background();
}

#[tokio::test]
async fn downloads_that_the_system_was_running_go_on_after_a_restart() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let server = ShareServer::start(&[
        ("root", "outside", "Live", None),
        ("intro", "root", "intro.txt", Some("opening words")),
        ("outro", "root", "outro.txt", Some("closing words")),
        ("encore", "root", "encore.txt", Some("one more song")),
    ])
    .await;
    let start_app = || {
        let (system, downloads) = FakeSystem::start(temp.path());
        let (mut app, receiver) = test_app(Config::default(), temp.path());
        app.host.system_downloads = Some(downloads);
        app.mega = server.client().with_system_downloads(downloads);
        (app, receiver, system, downloads)
    };
    let handles = ["intro", "outro", "encore"];
    let records = handles.map(|handle| unfinished_record(handle, temp.path()));
    persistence::store(&temp.path().join(SESSION_FILE), &records).expect("store session");
    let (mut app, _receiver, system, downloads) = start_app();
    downloads.restore([]);
    system.hold([0]);
    let sender = app.runner_sender.clone().unwrap();
    send(&mut app, Message::RunnerReady(sender)).await;
    for handle in ["intro", "encore"] {
        assert!(app.home.active_downloads()[handle].is_paused());
        let resume = HomeMessage::ResumeDownload(handle.to_string());
        send(&mut app, Message::Home(resume)).await;
    }
    wait_until(|| system.running().len() == 2).await;
    // The saved list does not have the encore, as if saving was turned off for it.
    app.download_records.remove("encore");
    send(&mut app, Message::Refresh).await;
    let left_by_system: Vec<_> = system.running().into_iter().map(|name| (name, 6)).collect();
    drop(app);

    let (mut app, mut receiver, system, downloads) = start_app();
    system.take_over(&left_by_system);
    downloads.restore(left_by_system);
    let sender = app.runner_sender.clone().unwrap();
    send(&mut app, Message::RunnerReady(sender)).await;

    assert!(!app.home.active_downloads()["intro"].is_paused());
    assert!(app.home.active_downloads()["outro"].is_paused());
    assert_eq!(system.running().len(), 1, "the encore was stopped");
    let [intro] = system.running().try_into().expect("one download runs");
    system.finish(&intro, &encrypt_ctr_zero_key(b"opening words"));
    while app.home.active_downloads().contains_key("intro") {
        let message = receiver.recv().await.expect("workers are running");
        let _ = app.update(Message::RunnerBatch(vec![message]));
    }
    let saved = std::fs::read_to_string(temp.path().join("Live/intro.txt"));
    assert_eq!(saved.expect("finished file"), "opening words");
    assert!(!downloads.was_running("intro"));
    app.session.take().unwrap().abort_background();
}

#[tokio::test]
async fn failed_and_dismissed_downloads_update_the_saved_list() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let contents = recording();
    let server = MegaServer::start(vec![damaged(&contents)], true).await;
    let (mut app, mut receiver) = test_app(immediate_failure(), temp.path());
    app.mega = server.client();
    let output = temp.path().join("music");
    app.queue_downloads(vec![QueuedDownload {
        download: recording_download(&output, &contents),
        source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
    }])
    .expect("queue download");
    run_until_drained(&mut app, &mut receiver).await;
    send(&mut app, Message::Refresh).await;

    let saved = persistence::load_from(&app.session_file).expect("load session");
    let [record] = saved.as_slice() else {
        panic!("expected one record, got {saved:?}");
    };
    assert_eq!(record.source_url, "https://mega.nz/file/Rb3kQ1xT#key");
    let unverified = output.join("concert.wav.unverified");
    assert_eq!(record.stopped, Some(StopReason::Unverified(unverified)));

    let dismiss = HomeMessage::DismissDownload("Rb3kQ1xT".to_string());
    let _ = app.update(Message::Home(dismiss));
    send(&mut app, Message::Refresh).await;
    assert!(!app.session_file.exists());
}

#[tokio::test]
async fn an_older_list_never_replaces_a_newer_one() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let (mut app, _receiver) = test_app(Config::default(), temp.path());
    app.queue_downloads(vec![paused("intro", temp.path())])
        .expect("queue first");
    let first_save = app.update(Message::Refresh);
    app.queue_downloads(vec![paused("outro", temp.path())])
        .expect("queue second");

    let during_first_save = app.update(Message::Refresh);
    assert_eq!(during_first_save.units(), 0, "one save at a time");
    let close = app.update(Message::CloseRequested);
    assert_eq!(close.units(), 0, "closing waits for the save");

    assert!(run_task(&mut app, first_save).await, "the window closes");
    assert_eq!(saved_handles(&app), ["intro", "outro"]);
}

#[tokio::test]
async fn downloads_that_could_not_be_restored_stay_saved() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let contents = recording();
    let session_file = temp.path().join(SESSION_FILE);
    persistence::store(&session_file, &[unfinished_record("intro", temp.path())]).unwrap();

    // Closing before anything was restored keeps the list.
    let (mut app, _receiver) = test_app(Config::default(), temp.path());
    assert!(send(&mut app, Message::CloseRequested).await);
    assert_eq!(saved_handles(&app), ["intro"]);
    drop(app);

    // This server does not know the link, as if MEGA could not be reached.
    let server = MegaServer::start(vec![contents.clone()], true).await;
    let (mut app, mut receiver) = test_app(Config::default(), temp.path());
    app.mega = server.client();
    let sender = app.runner_sender.clone().unwrap();
    send(&mut app, Message::RunnerReady(sender)).await;
    app.queue_downloads(vec![QueuedDownload {
        download: recording_download(temp.path(), &contents),
        source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
    }])
    .expect("queue another download");
    run_until_drained(&mut app, &mut receiver).await;
    send(&mut app, Message::Refresh).await;
    assert_eq!(saved_handles(&app), ["intro"]);

    assert_eq!(app.unrestored_count(), 1, "the user can see and remove it");

    let _ = app.update(Message::Home(HomeMessage::RemoveUnrestored));
    send(&mut app, Message::Refresh).await;
    assert_eq!(app.unrestored_count(), 0);
    assert!(!app.session_file.exists());
}

#[tokio::test]
async fn a_damaged_list_is_kept_as_a_backup_and_does_not_block_closing() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    std::fs::write(temp.path().join(SESSION_FILE), r#"{ "version": 1, "rec"#).unwrap();
    let (mut app, _receiver) = test_app(Config::default(), temp.path());
    assert!(app.error_modal.as_ref().unwrap().contains("backup"));

    app.queue_downloads(vec![paused("intro", temp.path())])
        .expect("queue download");
    assert!(send(&mut app, Message::CloseRequested).await);

    assert_eq!(saved_handles(&app), ["intro"]);
    let is_backup = |name: &str| name.starts_with("download-session.json.backup.");
    let backups = std::fs::read_dir(temp.path())
        .unwrap()
        .filter(|entry| is_backup(&entry.as_ref().unwrap().file_name().to_string_lossy()));
    assert_eq!(backups.count(), 1);
}

#[tokio::test]
async fn a_download_cancelled_during_the_restore_stays_cancelled() {
    use crate::app::RestoredDownloads;

    let temp = tempfile::TempDir::new().expect("temp dir");
    let saved = ["again", "unreachable"].map(|handle| unfinished_record(handle, temp.path()));
    persistence::store(&temp.path().join(SESSION_FILE), &saved).expect("save session");
    let (mut app, _receiver) = test_app(Config::default(), temp.path());

    // While MEGA is slow to answer, the user imports one of them again and cancels it.
    app.queue_downloads(vec![paused("again", temp.path())])
        .expect("queue again");
    let _ = app.update(Message::Home(HomeMessage::CancelDownloads));
    let _ = app.update(Message::RestoreFinished(RestoredDownloads {
        downloads: vec![paused("again", temp.path())],
        stopped: vec![(
            paused("again", temp.path()),
            StopReason::Failed("timed out".to_string()),
        )],
        retained_records: saved.to_vec(),
        errors: Vec::new(),
    }));
    send(&mut app, Message::Refresh).await;

    assert!(!app.home.has_active_downloads());
    assert!(stopped_statuses(&app.home).is_empty());
    assert_eq!(saved_handles(&app), ["unreachable"]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_damaged_list_that_cannot_be_set_aside_is_never_replaced() {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::TempDir::new().expect("temp dir");
    let damaged = r#"{ "version": 1, "rec"#;
    std::fs::write(temp.path().join(SESSION_FILE), damaged).unwrap();
    std::fs::write(temp.path().join("download-session.lock"), "").unwrap();
    set_permissions(temp.path(), Permissions::from_mode(0o500)).unwrap();
    let (mut app, _receiver) = test_app(Config::default(), temp.path());
    set_permissions(temp.path(), Permissions::from_mode(0o700)).unwrap();

    assert!(app.error_modal.as_ref().unwrap().contains("not saved"));
    app.queue_downloads(vec![paused("intro", temp.path())])
        .expect("queue download");
    assert!(send(&mut app, Message::CloseRequested).await);
    assert_eq!(std::fs::read_to_string(&app.session_file).unwrap(), damaged);
}

#[tokio::test]
async fn without_a_lock_nothing_is_saved_and_the_user_knows() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    std::fs::create_dir(temp.path().join("download-session.lock")).unwrap();
    let config = Config {
        persist_download_sessions: false,
        ..Config::default()
    };
    let (mut app, _receiver) = test_app(config, temp.path());
    assert!(
        app.error_modal.is_none(),
        "nothing is lost with the setting off"
    );
    app.queue_downloads(vec![paused("intro", temp.path())])
        .expect("queue download");

    let turn_on = SettingsMessage::PersistDownloadSessionsChanged(true);
    let _ = app.update(Message::Settings(turn_on));
    send(&mut app, Message::Settings(SettingsMessage::SaveConfig)).await;

    assert!(app.error_modal.as_ref().unwrap().contains("not saved"));
    assert!(send(&mut app, Message::CloseRequested).await);
    assert!(!app.session_file.exists());
}

#[tokio::test]
async fn a_list_that_cannot_be_saved_is_reported_once_and_the_app_can_close() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let (mut app, _receiver) = test_app(Config::default(), temp.path());
    // A folder in its place keeps the file from being written.
    std::fs::create_dir_all(app.session_file.join("folder")).unwrap();
    app.queue_downloads(vec![paused("intro", temp.path())])
        .expect("queue download");

    assert!(!send(&mut app, Message::CloseRequested).await);
    assert!(app.error_modal.take().is_some());
    send(&mut app, Message::Refresh).await;
    assert!(app.error_modal.is_none(), "one report is enough");
    assert!(send(&mut app, Message::CloseRequested).await);
}

#[tokio::test]
async fn turning_the_setting_off_removes_the_list_even_during_a_save() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let (mut app, _receiver) = test_app(Config::default(), temp.path());
    app.queue_downloads(vec![paused("intro", temp.path())])
        .expect("queue download");
    let save = app.update(Message::Refresh);

    let turn = |on| Message::Settings(SettingsMessage::PersistDownloadSessionsChanged(on));
    let _ = app.update(turn(false));
    send(&mut app, Message::Settings(SettingsMessage::SaveConfig)).await;
    run_task(&mut app, save).await;
    send(&mut app, Message::Refresh).await;
    assert!(!app.session_file.exists());

    let _ = app.update(turn(true));
    send(&mut app, Message::Settings(SettingsMessage::SaveConfig)).await;
    assert_eq!(saved_handles(&app), ["intro"]);
    app.session.take().unwrap().abort_background();
}

#[tokio::test]
async fn a_second_copy_of_the_app_leaves_the_list_alone() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let (mut first, _first_receiver) = test_app(Config::default(), temp.path());
    first
        .queue_downloads(vec![paused("intro", temp.path())])
        .expect("queue in the first copy");
    send(&mut first, Message::Refresh).await;

    let (mut second, _second_receiver) = test_app(Config::default(), temp.path());
    assert!(
        second
            .error_modal
            .as_ref()
            .unwrap()
            .contains("already open")
    );
    assert!(second.unrestored.is_empty());
    second
        .queue_downloads(vec![paused("outro", temp.path())])
        .expect("queue in the second copy");
    assert!(send(&mut second, Message::CloseRequested).await);
    assert_eq!(saved_handles(&first), ["intro"]);

    first.session.take().unwrap().abort_background();
}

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
    let (mut app, _receiver) = test_app(Config::default(), temp.path());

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

#[tokio::test]
async fn accepted_restored_download_is_visible_with_seeded_progress() {
    use crate::app::RestoredDownloads;

    let temp = tempfile::TempDir::new().expect("temp dir");
    let file = MegaFile::new(
        file_node("restored-handle", "restored.bin", 1_024),
        PathBuf::from("saved"),
    );
    let download = Download::new(&file, Path::new("downloads"));
    download.set_downloaded(256);
    download.pause();
    let session_file = temp.path().join(SESSION_FILE);
    let record = unfinished_record("restored-handle", temp.path());
    persistence::store(&session_file, &[record]).expect("save session");
    let (mut app, _receiver) = test_app(Config::default(), temp.path());

    let _ = app.update(Message::RestoreFinished(RestoredDownloads {
        downloads: vec![QueuedDownload {
            download,
            source_url: "https://mega.nz/file/restored#key".to_string(),
        }],
        stopped: Vec::new(),
        retained_records: Vec::new(),
        errors: Vec::new(),
    }));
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
        server.client(),
        vec![
            record("intro", Some(temp.path().to_path_buf())),
            // Written by 1.4.4, which only knew the default folder.
            record("outro", None),
        ],
    )
    .await;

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
    // The unverified copy itself has been deleted since the last run.
    let missing_copy = output.join("Live/damaged.txt.unverified");
    persistence::store(
        &temp.path().join(SESSION_FILE),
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

    let (mut app, mut receiver) = test_app(Config::default(), temp.path());
    app.mega = server.client();
    let sender = app.runner_sender.clone().unwrap();
    send(&mut app, Message::RunnerReady(sender)).await;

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
    send(&mut app, Message::Refresh).await;
    assert_eq!(saved_handles(&app), ["damaged", "failed", "paused"]);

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
    send(&mut app, Message::Refresh).await;
    assert!(!app.session_file.exists(), "nothing is left to save");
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
        server.client(),
        vec![
            record("folder", &music, failed.clone()),
            record("parent", &blocked, failed),
            record("unfinished", &unreadable, None),
            record("ordinary", &music, None),
        ],
    )
    .await;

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
