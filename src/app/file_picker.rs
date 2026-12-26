//! The system's file and folder pickers.

use std::path::PathBuf;

/// Android's pickers return content URIs, but downloads and proxy lists need
/// file paths, so the app offers no pickers there.
pub(crate) const AVAILABLE: bool = cfg!(not(target_os = "android"));

/// Returns None when the user cancels.
#[cfg(not(target_os = "android"))]
pub(crate) fn pick_text_file() -> Result<Option<PathBuf>, String> {
    native_dialog::FileDialogBuilder::default()
        .add_filter("Text File", ["txt"])
        .open_single_file()
        .show()
        .map_err(|error| error.to_string())
}

/// Returns None when the user cancels.
#[cfg(not(target_os = "android"))]
pub(crate) fn pick_folder() -> Result<Option<PathBuf>, String> {
    native_dialog::FileDialogBuilder::default()
        .open_single_dir()
        .show()
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "android")]
pub(crate) fn pick_text_file() -> Result<Option<PathBuf>, String> {
    Err("not supported on Android yet".to_string())
}

#[cfg(target_os = "android")]
pub(crate) fn pick_folder() -> Result<Option<PathBuf>, String> {
    Err("not supported on Android yet".to_string())
}
