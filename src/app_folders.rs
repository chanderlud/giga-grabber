//! Where the app keeps its own files, and where it saves downloads by default.

use std::path::PathBuf;

/// Folder for the config, the saved session and the log.
pub(crate) fn data_dir() -> PathBuf {
    // Without a home folder, the files go where the app was started.
    dirs::data_local_dir().map_or_else(PathBuf::new, |folder| folder.join("giga-grabber"))
}

/// Folder for downloads when the user has not chosen one.
pub(crate) fn default_download_dir() -> PathBuf {
    // Linux only names a download folder when the desktop has set one up.
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .unwrap_or_default()
        .join("Giga Grabber")
}
