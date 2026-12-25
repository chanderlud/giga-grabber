//! What the app shows and does while MEGA's bandwidth limit lasts.

use super::test_app;
use crate::app::screens::HomeMessage;
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::{App, Message};
use crate::client::tests::file_node;
use crate::config::Config;
use crate::session::tests::session_id;
use crate::{Download, MegaFile, RunnerMessage};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::Receiver;

/// Starts two downloads and lets MEGA refuse them for two hours.
async fn limited_app(folder: &Path, config: Config) -> (App, Receiver<RunnerMessage>) {
    let blocker = folder.join("blocker");
    std::fs::write(&blocker, b"").expect("write blocker");
    let (mut app, receiver) = test_app(config, folder);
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
    // The worker pauses a transfer before it reports the limit.
    app.home.active_downloads()["first"].pause();
    report_limit(&mut app, "first");
    (app, receiver)
}

fn report_limit(app: &mut App, handle: &str) {
    let _ = app.update(Message::RunnerBatch(vec![RunnerMessage::OutOfBandwidth {
        session_id: session_id(app.session.as_ref().unwrap()),
        handle: handle.to_string(),
        error: "MEGA is out of bandwidth".to_string(),
        retry_after: Some(Duration::from_secs(2 * 60 * 60)),
    }]));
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

#[tokio::test]
async fn reports_that_arrive_late_respect_what_the_user_chose() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let (mut app, _receiver) = limited_app(temp.path(), Config::default()).await;
    let later = SystemTime::now() + Duration::from_secs(3 * 60 * 60);

    // Both workers were refused, but the second report is still on its way.
    let _ = app.update(Message::Home(HomeMessage::PauseDownload(
        "second".to_string(),
    )));
    let _ = app.update(Message::Home(HomeMessage::ResumeDownload(
        "first".to_string(),
    )));
    report_limit(&mut app, "second");

    assert!(!is_paused(&app, "first"), "the user is trying this one");
    app.resume_after_limit(later);
    assert!(is_paused(&app, "second"), "the user paused this one");
    app.session.take().unwrap().abort_background();
}
