use crate::app::screens::HomeMessage;
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::tests::{send, test_app};
use crate::app::{App, Host, Message, Picked, Route, SettingsMessage};
use crate::client::tests::file_node;
use crate::config::Config;
use crate::{Download, MegaFile};
use iced::{Padding, Task};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;

thread_local! {
    static LEFT: Cell<usize> = const { Cell::new(0) };
    static SCROLLED: Cell<usize> = const { Cell::new(0) };
    static DARK_BARS: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    static REPORTS: RefCell<Vec<Option<String>>> = const { RefCell::new(Vec::new()) };
    static FOLDER: RefCell<Picked<PathBuf>> = const { RefCell::new(Ok(None)) };
}

/// A phone that records what the app asks of it and has no browser.
fn phone() -> Host {
    Host {
        open_url: |_| Err("No Activity found to handle Intent".to_string()),
        pick_folder: Some(|| Task::done(FOLDER.with_borrow(Clone::clone))),
        pick_text_file: Some(|| {
            Task::done(Ok(Some(
                b"# office\n10.0.0.1:3128\nnot a proxy\nsocks5://10.0.0.2:1080\n".to_vec(),
            )))
        }),
        scroll_to_focused: || {
            SCROLLED.set(SCROLLED.get() + 1);
            Task::none()
        },
        set_system_bars_dark: Some(|dark| DARK_BARS.with_borrow_mut(|bars| bars.push(dark))),
        leave: Some(|| LEFT.set(LEFT.get() + 1)),
        report_transfers: Some(|transfers| {
            REPORTS.with_borrow_mut(|reports| reports.push(transfers.map(str::to_string)));
        }),
        ..Host::default()
    }
}

fn app_on_phone(folder: &tempfile::TempDir) -> App {
    let (mut app, _receiver) = test_app(Config::default(), folder.path());
    app.host = phone();
    app
}

#[test]
fn going_back_closes_the_dialog_then_returns_home_then_leaves() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = app_on_phone(&folder);
    app.route = Route::Settings;
    app.error_modal = Some("Failed to load link".to_string());

    let _ = app.update(Message::Back);
    assert_eq!(app.error_modal, None);
    assert_eq!(app.route, Route::Settings);

    let _ = app.update(Message::Back);
    assert_eq!(app.route, Route::Home);
    assert_eq!(LEFT.get(), 0);

    let _ = app.update(Message::Back);
    assert_eq!(LEFT.get(), 1);
}

#[test]
fn a_release_page_that_cannot_be_opened_is_reported() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = app_on_phone(&folder);

    let _ = app.update(Message::OpenUrl(
        "https://github.com/chanderlud/giga-grabber/releases/latest".to_string(),
    ));

    assert_eq!(
        app.error_modal.as_deref(),
        Some("Failed to open release page: No Activity found to handle Intent")
    );
}

#[test]
fn only_an_opening_keyboard_scrolls_to_the_focused_field() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = app_on_phone(&folder);
    let system_bars = Padding::ZERO.top(52.0).bottom(24.0);
    let with_keyboard = system_bars.bottom(320.0);

    let _ = app.update(Message::InsetsChanged(system_bars));
    SCROLLED.set(0);
    let _ = app.update(Message::InsetsChanged(with_keyboard));
    assert_eq!(SCROLLED.get(), 1);
    assert_eq!(app.insets, with_keyboard);

    let _ = app.update(Message::InsetsChanged(system_bars));
    assert_eq!(SCROLLED.get(), 1);
    assert_eq!(app.insets, system_bars);
}

#[test]
fn system_bars_follow_the_chosen_theme() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = app_on_phone(&folder);

    for theme in ["Light", "Tokyo Night"] {
        let _ = app.update(Message::Settings(SettingsMessage::ThemeChanged(
            theme.to_string(),
        )));
    }
    let _ = app.update(Message::Settings(SettingsMessage::ResetConfig));

    // The default theme is dark.
    assert_eq!(DARK_BARS.take(), [false, true, true]);
}

#[tokio::test]
async fn running_downloads_are_reported_once_until_they_are_paused() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = app_on_phone(&folder);
    // Nothing can be saved below a file, so these downloads never use the network.
    let blocked = folder.path().join("blocked");
    std::fs::write(&blocked, b"").unwrap();
    for (handle, size) in [("disc-1", 1_572_864), ("disc-2", 524_288)] {
        let file = MegaFile::new(
            file_node(handle, format!("{handle}.iso"), size),
            PathBuf::from("Live"),
        );
        let download = Download::new(&file, &blocked);
        app.home.add_active_download(download.clone());
        app.queue_downloads(vec![QueuedDownload {
            download,
            source_url: format!("https://mega.nz/file/{handle}#key"),
        }])
        .unwrap();
    }

    let _ = app.update(Message::Refresh);
    let _ = app.update(Message::Refresh);
    let _ = app.update(Message::Home(HomeMessage::PauseDownload("disc-1".into())));
    let _ = app.update(Message::Home(HomeMessage::PauseDownloads));

    assert_eq!(
        REPORTS.take(),
        [
            Some("2 downloads, 2.00 MB left".to_string()),
            Some("1 download, 512.0 KB left".to_string()),
            None,
        ]
    );
    app.session.take().unwrap().abort_background();
}

#[tokio::test]
async fn a_picked_folder_is_used_and_a_refused_one_is_explained() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = app_on_phone(&folder);
    let films = folder.path().join("Films");
    let choose = || Message::Settings(SettingsMessage::ChooseDownloadDir);

    FOLDER.set(Ok(Some(films.clone())));
    send(&mut app, choose()).await;
    assert_eq!(app.settings.config.download_dir, Some(films.clone()));

    // Cancelling and picking a folder that cannot be used both keep the last one.
    FOLDER.set(Ok(None));
    send(&mut app, choose()).await;
    assert_eq!(app.error_modal, None);
    FOLDER.set(Err("Choose a folder inside Download.".to_string()));
    send(&mut app, choose()).await;
    assert_eq!(
        app.error_modal.as_deref(),
        Some("Choose a folder inside Download.")
    );
    assert_eq!(app.settings.config.download_dir, Some(films));
}

#[tokio::test]
async fn a_picked_proxy_list_is_imported() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = app_on_phone(&folder);

    send(&mut app, Message::Settings(SettingsMessage::AddProxies)).await;

    let proxies: Vec<_> = app
        .settings
        .config
        .proxies
        .iter()
        .map(|proxy| proxy.as_str())
        .collect();
    assert_eq!(proxies, ["http://10.0.0.1:3128/", "socks5://10.0.0.2:1080"]);
    assert_eq!(
        app.error_modal.as_deref(),
        Some("Skipped lines that are not proxies: 3")
    );
}
