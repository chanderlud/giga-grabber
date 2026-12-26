//! Starts Giga Grabber on iOS and connects it to the system.
#![cfg(target_os = "ios")]

use giga_grabber::Host;
use iced::futures::SinkExt;
use iced::{Padding, Subscription, stream};
use log::error;
use std::ffi::{CStr, CString, OsStr, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::LazyLock;
use tokio::sync::watch;

static INSETS: LazyLock<watch::Sender<Padding>> =
    LazyLock::new(|| watch::Sender::new(Padding::ZERO));

// Implemented in GigaGrabber/System.m
unsafe extern "C" {
    fn system_open_url(url: *const c_char) -> bool;
    fn system_set_dark(dark: bool);
}

/// Called by main.m with the folders of the app. Returns only when the app fails to start.
///
/// # Safety
/// Both paths must be valid C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn start_app(data_folder: *const c_char, download_folder: *const c_char) {
    // SAFETY: the caller passes valid C strings.
    let (data_folder, download_folder) = unsafe { (path(data_folder), path(download_folder)) };
    giga_grabber::set_folders(data_folder, download_folder);
    giga_grabber::start_logging();

    let host = Host {
        open_url,
        fonts: Vec::new,
        insets,
        scroll_to_focused: iced_android::scroll_to_focused,
        set_system_bars_dark: Some(|dark| unsafe { system_set_dark(dark) }),
        leave: None,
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

/// # Safety
/// The path must be a valid C string.
unsafe fn path(path: *const c_char) -> PathBuf {
    let path = unsafe { CStr::from_ptr(path) };
    PathBuf::from(OsStr::from_bytes(path.to_bytes()))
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
