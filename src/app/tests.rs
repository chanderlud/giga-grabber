use super::{
    App, Import, Message, Route, Settings, mega_builder, restore_downloads, restore_records,
    retain_download_records,
};
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::screens::home::Home;
use crate::app::screens::home::tests::stopped_statuses;
use crate::app::screens::import::ImportedFiles;
use crate::app::screens::{ChooseFiles, ChooseFilesMessage, HomeMessage};
use crate::config::Config;
use crate::mega_client::tests::{file_node, file_node_with_contents};
use crate::session::tests::session_id;
use crate::session_persistence::{self, DownloadSessionRecord, SESSION_PATH, StopReason};
use crate::worker::tests::mega_server::{MegaServer, damaged, recording, recording_download};
use crate::worker::tests::share_server::{ShareServer, link};
use crate::{Download, MegaFile, RunnerMessage};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::{Receiver, channel};
use tokio::time::timeout;

fn test_app(config: Config) -> (App, Receiver<RunnerMessage>) {
    let (sender, receiver) = channel(64);
    let app = App {
        mega: mega_builder(&config).expect("build client"),
        settings: Settings::new(config),
        import: Import::new(),
        choose_files: None,
        home: Home::new(),
        session: None,
        runner_sender: Some(sender),
        file_handles: HashSet::new(),
        download_records: HashMap::new(),
        persist_download_sessions: false,
        session_file: PathBuf::from(SESSION_PATH),
        restore_started: false,
        restore_pending: false,
        close_pending: false,
        route: Route::Home,
        error_modal: None,
        update_release: None,
    };
    (app, receiver)
}

#[tokio::test]
async fn settings_apply_routes_an_active_download_retry_through_the_new_proxy() -> anyhow::Result<()>
{
    use super::SettingsMessage;
    use crate::ProxyMode;
    use crate::app::screens::settings::Section as SettingsSection;
    use anyhow::{Context, ensure};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};

    async fn accept_connect(listener: &TcpListener) -> anyhow::Result<TcpStream> {
        let (mut stream, _) = listener.accept().await?;
        let mut request_line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut request_line)
            .await?;
        ensure!(
            request_line.starts_with("CONNECT "),
            "received {request_line:?}"
        );
        Ok(stream)
    }

    let original = TcpListener::bind("127.0.0.1:0").await?;
    let applied = TcpListener::bind("127.0.0.1:0").await?;
    let config = Config {
        proxy_mode: ProxyMode::Single,
        proxies: vec![format!("http://{}", original.local_addr()?).parse()?],
        max_workers: 1,
        max_retries: 2,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        check_for_updates: false,
        ..Config::default()
    };
    let (mut app, _receiver) = test_app(config);
    app.route = Route::Settings;
    let temp = tempfile::tempdir()?;
    let download = Download::new(
        &MegaFile::new(
            file_node("A1b2C3", "concert.flac", 2_097_152),
            temp.path().to_path_buf(),
        ),
        Path::new("downloads"),
    );
    app.queue_downloads(vec![QueuedDownload {
        download,
        source_url: "https://mega.nz/file/A1b2C3#key".to_string(),
    }])
    .map_err(anyhow::Error::msg)?;

    let deadline = Duration::from_secs(5);
    let observation = timeout(deadline, async {
        let mut first = accept_connect(&original).await?;
        let proxy_url = format!("http://{}", applied.local_addr()?);
        let _ = app.update(Message::Settings(SettingsMessage::ProxyUrlChanged(
            proxy_url,
        )));
        let _ = app.update(Message::Settings(SettingsMessage::SectionSelected(
            SettingsSection::General,
        )));
        let _ = app.update(Message::Settings(SettingsMessage::RebuildMega));
        ensure!(
            app.error_modal.is_none(),
            "Apply failed: {:?}",
            app.error_modal
        );
        ensure!(
            app.settings.section() == SettingsSection::General,
            "Apply moved settings to {:?}",
            app.settings.section()
        );

        // Refuse the tunnel only after Apply, so the existing worker retries the same file.
        first
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .await?;
        tokio::select! {
            result = accept_connect(&applied) => { result?; }
            _ = original.accept() => anyhow::bail!("the retry used the original proxy after Apply"),
        }
        Ok(())
    })
    .await;

    let session = app
        .session
        .as_mut()
        .context("Apply removed the active session")?;
    timeout(deadline, session.finish())
        .await
        .context("worker did not stop")?;
    observation.context("timed out waiting for the transfer's proxy CONNECT")?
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

/// Feeds worker messages to the app until its session drains.
async fn run_until_drained(app: &mut App, receiver: &mut Receiver<RunnerMessage>) {
    timeout(Duration::from_secs(20), async {
        while app.session.is_some() {
            let message = receiver.recv().await.expect("workers are running");
            let _ = app.update(Message::RunnerBatch(vec![message]));
        }
    })
    .await
    .expect("session did not drain");
}

fn immediate_failure() -> Config {
    Config {
        max_retries: 1,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        ..Config::default()
    }
}

#[tokio::test]
async fn an_unverified_download_can_be_retried_until_it_matches() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let contents = recording();
    let bad = damaged(&contents);
    let server = MegaServer::start(vec![bad.clone(), bad, contents.clone()], true).await;
    let (mut app, mut receiver) = test_app(immediate_failure());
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
    let (mut app, mut receiver) = test_app(immediate_failure());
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
    use super::RestoredDownloads;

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
async fn changing_the_download_folder_only_affects_new_downloads() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let old_folder = temp.path().join("old");
    let new_folder = temp.path().join("new");
    let contents = recording();
    let server = MegaServer::start(vec![contents.clone()], true).await;
    let (mut app, mut receiver) = test_app(Config {
        download_dir: Some(old_folder.clone()),
        ..Config::default()
    });
    app.mega = server.client();
    let queue_from_import = |app: &mut App, handle: &str, name: &str| {
        let node = file_node_with_contents(handle, name, &contents);
        app.choose_files = Some(ChooseFiles::new(vec![ImportedFiles {
            files: vec![MegaFile::new(node, PathBuf::from("Live"))],
            source_url: format!("https://mega.nz/file/{handle}#key"),
        }]));
        let _ = app.update(Message::ChooseFiles(ChooseFilesMessage::AddFiles));
    };

    queue_from_import(&mut app, "first", "first.wav");
    app.settings.config.download_dir = Some(new_folder.clone());
    queue_from_import(&mut app, "second", "second.wav");
    let recorded = |app: &App, handle: &str| app.download_records[handle].output_root.clone();
    assert_eq!(recorded(&app, "first"), Some(old_folder.clone()));
    assert_eq!(recorded(&app, "second"), Some(new_folder.clone()));
    run_until_drained(&mut app, &mut receiver).await;

    for path in [
        old_folder.join("Live/first.wav"),
        new_folder.join("Live/second.wav"),
    ] {
        assert_eq!(std::fs::read(&path).expect("read download"), contents);
    }
    assert!(!old_folder.join("Live/second.wav").exists());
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

/// Starts two downloads and lets MEGA refuse them for two hours.
async fn limited_app(folder: &Path, config: Config) -> (App, Receiver<RunnerMessage>) {
    let blocker = folder.join("blocker");
    std::fs::write(&blocker, b"").expect("write blocker");
    let (mut app, receiver) = test_app(config);
    for handle in ["first", "second"] {
        let node = file_node(handle, format!("{handle}.iso"), 1_024);
        let file = MegaFile::new(node, PathBuf::from("Live"));
        let download = Download::new(&file, &blocker);
        app.home.add_active_download(download.clone());
        app.queue_downloads(vec![QueuedDownload {
            download,
            source_url: format!("https://mega.nz/file/{handle}#key"),
        }])
        .expect("queue download");
    }
    let _ = app.update(Message::RunnerBatch(vec![RunnerMessage::OutOfBandwidth {
        session_id: session_id(app.session.as_ref().unwrap()),
        handle: "first".to_string(),
        error: "MEGA is out of bandwidth".to_string(),
        retry_after: Some(Duration::from_secs(2 * 60 * 60)),
    }]));
    (app, receiver)
}

fn is_paused(app: &App, handle: &str) -> bool {
    app.home.active_downloads()[handle].is_paused()
}

#[tokio::test]
async fn the_app_resumes_by_itself_after_the_limit() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let (mut app, _receiver) = limited_app(temp.path(), Config::default()).await;
    let now = SystemTime::now();
    let later = now + Duration::from_secs(2 * 60 * 60 + 60);

    assert!(is_paused(&app, "first") && is_paused(&app, "second"));
    assert!(app.error_modal.is_none(), "the notice replaces the dialog");
    assert_eq!(
        app.quota_notice(now).as_deref(),
        Some("MEGA's bandwidth limit was reached. 2 downloads resume in 2 h.")
    );

    // Pausing by hand means the user decides when this one continues.
    let _ = app.update(Message::Home(HomeMessage::PauseDownload(
        "second".to_string(),
    )));
    assert!(
        app.quota_notice(now)
            .unwrap()
            .contains("1 download resumes")
    );
    app.resume_after_limit(now);
    assert!(is_paused(&app, "first"));
    app.resume_after_limit(later);
    assert!(!is_paused(&app, "first"));
    assert!(is_paused(&app, "second"));
    assert_eq!(app.quota_notice(later), None);
    app.session.take().unwrap().abort_background();
}

#[tokio::test]
async fn without_automatic_resume_the_user_starts_downloads_again() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let config = Config {
        resume_after_limit: false,
        ..Config::default()
    };
    let (mut app, _receiver) = limited_app(temp.path(), config).await;
    let later = SystemTime::now() + Duration::from_secs(24 * 60 * 60);

    assert!(app.error_modal.is_some());
    app.resume_after_limit(later);
    assert!(is_paused(&app, "first") && is_paused(&app, "second"));
    assert!(app.quota_notice(later).unwrap().ends_with("to try again."));

    let _ = app.update(Message::Home(HomeMessage::ResumeDownloads));
    assert!(!is_paused(&app, "first") && !is_paused(&app, "second"));
    assert_eq!(app.quota_notice(later), None);
    app.session.take().unwrap().abort_background();
}
