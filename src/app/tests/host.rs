use crate::app::tests::test_app;
use crate::app::{App, Host, Message, Route, SettingsMessage};
use crate::config::Config;
use iced::{Padding, Task};
use std::cell::{Cell, RefCell};

thread_local! {
    static LEFT: Cell<usize> = const { Cell::new(0) };
    static SCROLLED: Cell<usize> = const { Cell::new(0) };
    static DARK_BARS: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
}

/// A phone that records what the app asks of it and has no browser.
fn phone() -> Host {
    Host {
        open_url: |_| Err("No Activity found to handle Intent".to_string()),
        scroll_to_focused: || {
            SCROLLED.set(SCROLLED.get() + 1);
            Task::none()
        },
        set_system_bars_dark: Some(|dark| DARK_BARS.with_borrow_mut(|bars| bars.push(dark))),
        leave: Some(|| LEFT.set(LEFT.get() + 1)),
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
