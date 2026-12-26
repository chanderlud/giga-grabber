//! Starts Giga Grabber on iOS and connects it to the system.
#![cfg(target_os = "ios")]

use giga_grabber::Host;
use iced::advanced::graphics::text::font_system;
use iced::advanced::input_method;
use iced::futures::SinkExt;
use iced::keyboard::key::{Code, Physical};
use iced::keyboard::{self, Key, Location, Modifiers};
use iced::theme::Mode;
use iced::widget::ime_context;
use iced::{Event, Padding, Point, Subscription, stream};
use iced_winit::ios::{send_event, set_system_theme};
use log::error;
use std::ffi::{CStr, CString, OsStr, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::LazyLock;
use tokio::sync::watch;

mod downloads;

static INSETS: LazyLock<watch::Sender<Padding>> =
    LazyLock::new(|| watch::Sender::new(Padding::ZERO));

// Implemented in GigaGrabber/System.m
unsafe extern "C" {
    fn system_open_url(url: *const c_char) -> bool;
    fn system_set_dark(dark: bool);
    fn system_show_text_menu(x: f32, y: f32, has_selection: bool);
}

/// Called by main.m with the folders of the app. Returns only when the app fails to start.
///
/// # Safety
/// Both paths must be valid C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn start_app(data_folder: *const c_char, download_folder: *const c_char) {
    // SAFETY: the caller passes valid C strings.
    let (data_folder, download_folder) = unsafe { (path(data_folder), path(download_folder)) };
    giga_grabber::set_folders(data_folder.clone(), download_folder);
    giga_grabber::start_logging();
    let system_downloads = downloads::start_session(&data_folder);
    load_system_fonts();
    ime_context::set_menu_handler(|position: Point, has_selection| unsafe {
        system_show_text_menu(position.x, position.y, has_selection);
    });

    let host = Host {
        open_url,
        pick_folder: None,
        pick_text_file: None,
        fonts: Vec::new,
        insets,
        scroll_to_focused: iced_android::scroll_to_focused,
        set_system_bars_dark: Some(|dark| unsafe { system_set_dark(dark) }),
        leave: None,
        report_transfers: Some(downloads::report_transfers),
        system_downloads: Some(system_downloads),
    };
    if let Err(error) = giga_grabber::run_gui(host) {
        error!("The app stopped: {error}");
    }
}

/// Called by System.m when the space covered by system bars or the keyboard changes.
#[unsafe(no_mangle)]
pub extern "C" fn insets_changed(top: f32, right: f32, bottom: f32, left: f32) {
    INSETS.send_replace(Padding {
        top,
        right,
        bottom,
        left,
    });
}

/// Called by System.m when the app starts and when the system switches between light and dark.
#[unsafe(no_mangle)]
pub extern "C" fn system_theme_changed(dark: bool) {
    set_system_theme(if dark { Mode::Dark } else { Mode::Light });
}

/// Called by System.m to press a letter together with the shortcut key, such as c to copy.
#[unsafe(no_mangle)]
pub extern "C" fn shortcut_pressed(letter: c_char) {
    let (letter, code) = match letter as u8 {
        b'x' => ("x", Code::KeyX),
        b'c' => ("c", Code::KeyC),
        _ => ("a", Code::KeyA),
    };
    let key = Key::Character(letter.into());
    let modifiers = Modifiers::COMMAND;
    for event in [
        keyboard::Event::ModifiersChanged(modifiers),
        keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        },
        keyboard::Event::ModifiersChanged(Modifiers::empty()),
    ] {
        send_event(Event::Keyboard(event));
    }
}

/// Called by System.m to insert text at the cursor.
///
/// # Safety
/// The text must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_pasted(text: *const c_char) {
    let text = unsafe { crate::text(text) };
    send_event(Event::InputMethod(input_method::Event::Commit(text)));
}

/// # Safety
/// The text must be a valid C string.
unsafe fn text(text: *const c_char) -> String {
    let text = unsafe { CStr::from_ptr(text) };
    text.to_string_lossy().into_owned()
}

/// # Safety
/// The path must be a valid C string.
unsafe fn path(path: *const c_char) -> PathBuf {
    let path = unsafe { CStr::from_ptr(path) };
    PathBuf::from(OsStr::from_bytes(path.to_bytes()))
}

/// For text that the app's own fonts do not cover. iced looks for system fonts
/// where Linux keeps them.
fn load_system_fonts() {
    let Ok(mut fonts) = font_system().write() else {
        return;
    };
    let database = fonts.raw().db_mut();
    database.load_fonts_dir("/System/Library/Fonts");

    // This font has a box for every character, which would hide the fonts that can draw it.
    let last_resort: Vec<_> = database
        .faces()
        .filter(|face| face.post_script_name.contains("LastResort"))
        .map(|face| face.id)
        .collect();
    for id in last_resort {
        database.remove_face(id);
    }
}

fn open_url(url: &str) -> Result<(), String> {
    let url = CString::new(url).map_err(|error| error.to_string())?;
    if unsafe { system_open_url(url.as_ptr()) } {
        Ok(())
    } else {
        Err("no app can open this link".to_string())
    }
}

fn insets() -> Subscription<Padding> {
    Subscription::run(|| {
        stream::channel(1, async |mut output| {
            let mut changes = INSETS.subscribe();
            loop {
                let insets = *changes.borrow_and_update();
                if output.send(insets).await.is_err() || changes.changed().await.is_err() {
                    break;
                }
            }
        })
    })
}
