use crate::config::Config;
use crate::worker::client::{MegaClient, mega_builder};
use crate::{ProxyMode, SystemDownloads};
use iced::{Padding, Subscription, Task};
use std::borrow::Cow;
use std::path::PathBuf;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod desktop;

/// What the user picked, None when they cancelled, or why it cannot be used.
pub type Picked<T> = Result<Option<T>, String>;

/// Asks the user to pick something.
pub type Picker<T> = fn() -> Task<Picked<T>>;

/// What the app needs from the system it runs on. Desktop systems use the default.
///
/// Mobile systems are reached through crates that need a fork of iced, so the
/// crate that starts the app there passes these in.
#[derive(Clone, Copy)]
pub struct Host {
    /// Opens a web page outside the app.
    pub open_url: fn(&str) -> Result<(), String>,
    /// Asks for a folder to save downloads in. None hides the setting.
    pub pick_folder: Option<Picker<PathBuf>>,
    /// Asks for a text file and returns its contents. None hides proxy lists.
    pub pick_text_file: Option<Picker<Vec<u8>>>,
    /// Fonts for text that the app's own fonts do not cover, where iced cannot
    /// find the system's fonts by itself.
    pub fonts: fn() -> Vec<Cow<'static, [u8]>>,
    /// Space covered by system bars and the on-screen keyboard.
    pub insets: fn() -> Subscription<Padding>,
    /// Scrolls the focused text field into view.
    pub scroll_to_focused: fn() -> Task<()>,
    /// Matches the system bars drawn over the app to its dark or light theme.
    pub set_system_bars_dark: Option<fn(bool)>,
    /// Puts the app in the background when the user goes back from the first
    /// page. None on systems without a back gesture.
    pub leave: Option<fn()>,
    /// Told about running downloads in words such as "2 downloads, 1.20 GB left"
    /// whenever that changes, and None when no download runs. Systems that stop
    /// apps in the background use it to keep this one going.
    pub report_transfers: Option<fn(Option<&str>)>,
    /// Runs downloads outside the app, for systems that suspend apps in the
    /// background. None downloads everything in the app.
    pub system_downloads: Option<&'static SystemDownloads>,
}

impl Host {
    /// What runs the downloads outside the app. Proxies only work inside it.
    pub(crate) fn system_downloads_for(&self, config: &Config) -> Option<&'static SystemDownloads> {
        self.system_downloads
            .filter(|_| config.proxy_mode == ProxyMode::None)
    }

    pub(crate) fn build_client(&self, config: &Config) -> anyhow::Result<MegaClient> {
        let client = mega_builder(config)?;
        Ok(match self.system_downloads_for(config) {
            Some(downloads) => client.with_system_downloads(downloads),
            None => client,
        })
    }
}
