//! Connects downloads to the background session in GigaGrabber/Downloads.m.

use crate::{path, text};
use giga_grabber::{DownloadService, PartEnd, SystemDownloads};
use log::error;
use std::ffi::{CString, c_char};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

/// Long enough that starting a part costs little time. Pausing or a broken connection loses what
/// the running parts have received, so they should not be longer than needed.
const MIN_PART_LENGTH: u64 = 16 * 1024 * 1024;

static DOWNLOADS: OnceLock<SystemDownloads> = OnceLock::new();

/// Collects what `download_found` gets until `all_downloads_found`.
static FOUND: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

// Implemented in GigaGrabber/Downloads.m
unsafe extern "C" {
    fn system_start_session(parts_folder: *const c_char);
    fn system_start_download(name: *const c_char, url: *const c_char, start: u64, end: u64);
    fn system_stop_download(name: *const c_char);
    fn system_set_downloading(downloading: bool);
}

struct BackgroundSession;

impl DownloadService for BackgroundSession {
    fn start(&self, name: &str, url: &str, range: Range<u64>) {
        let (Ok(c_name), Ok(url)) = (CString::new(name), CString::new(url)) else {
            error!("MEGA sent a download link that cannot be used");
            return;
        };
        unsafe { system_start_download(c_name.as_ptr(), url.as_ptr(), range.start, range.end) };
    }

    fn stop(&self, names: &[String]) {
        for name in names
            .iter()
            .filter_map(|name| CString::new(name.as_str()).ok())
        {
            unsafe { system_stop_download(name.as_ptr()) };
        }
    }
}

/// Starts the session. Finished parts are kept in `data_folder`.
pub(crate) fn start_session(data_folder: &Path) -> &'static SystemDownloads {
    let folder = data_folder.join("parts");
    let c_folder = CString::new(folder.as_os_str().as_bytes());
    let downloads =
        DOWNLOADS.get_or_init(|| SystemDownloads::new(BackgroundSession, folder, MIN_PART_LENGTH));
    // Reports can arrive from here on.
    let c_folder = c_folder.expect("the path came from a C string");
    unsafe { system_start_session(c_folder.as_ptr()) };
    downloads
}

/// Lets the app use time in the background only while it downloads.
pub(crate) fn report_transfers(description: Option<&str>) {
    unsafe { system_set_downloading(description.is_some()) };
}

/// # Safety
/// The name must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn download_found(name: *const c_char, received: i64) {
    let name = unsafe { text(name) };
    let mut found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    found.push((name, byte_count(received)));
}

#[unsafe(no_mangle)]
pub extern "C" fn all_downloads_found() {
    let found = std::mem::take(&mut *FOUND.lock().unwrap_or_else(PoisonError::into_inner));
    if let Some(downloads) = DOWNLOADS.get() {
        downloads.restore(found);
    }
}

/// # Safety
/// The name must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn download_progressed(name: *const c_char, received: i64) {
    let name = unsafe { text(name) };
    if let Some(downloads) = DOWNLOADS.get() {
        downloads.report_progress(&name, byte_count(received));
    }
}

/// # Safety
/// The name and the path of the file must be valid C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn download_answered(
    name: *const c_char,
    status: i64,
    seconds_left: i64,
    file: *const c_char,
) {
    let end = PartEnd::Answered {
        status: u16::try_from(status).unwrap_or_default(),
        time_left: Some(seconds_left),
        contents: unsafe { path(file) },
    };
    unsafe { report_end(name, end) };
}

/// # Safety
/// The name and the reason must be valid C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn download_failed(name: *const c_char, reason: *const c_char) {
    let reason = unsafe { text(reason) };
    unsafe { report_end(name, PartEnd::Failed(reason)) };
}

/// # Safety
/// The name must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn download_stopped(name: *const c_char) {
    unsafe { report_end(name, PartEnd::Stopped) };
}

/// # Safety
/// The name must be a valid C string.
unsafe fn report_end(name: *const c_char, end: PartEnd) {
    let name = unsafe { text(name) };
    if let Some(downloads) = DOWNLOADS.get() {
        downloads.report_end(&name, end);
    }
}

/// The system uses negative numbers for unknown counts.
fn byte_count(count: i64) -> u64 {
    u64::try_from(count).unwrap_or_default()
}
