use iced::{Padding, Subscription, Task};
use std::borrow::Cow;
use std::process::Command;

/// What the app needs from the system it runs on. The default is a desktop.
///
/// Mobile systems are reached through crates that need a fork of iced, so the
/// crate that starts the app there passes these in.
#[derive(Clone, Copy)]
pub struct Host {
    /// Opens a web page outside the app.
    pub open_url: fn(&str) -> Result<(), String>,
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
}

impl Default for Host {
    fn default() -> Self {
        Self {
            open_url: open_url_in_browser,
            fonts: Vec::new,
            insets: Subscription::none,
            scroll_to_focused: Task::none,
            set_system_bars_dark: None,
            leave: None,
        }
    }
}

fn open_url_in_browser(url: &str) -> Result<(), String> {
    let mut command = browser_command(url);
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("browser exited with {status}")),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(target_os = "macos")]
fn browser_command(url: &str) -> Command {
    let mut command = Command::new("open");
    command.arg(url);
    command
}

#[cfg(target_os = "windows")]
fn browser_command(url: &str) -> Command {
    let mut command = Command::new("cmd");
    command.args(["/C", "start", "", url]);
    command
}

#[cfg(all(unix, not(target_os = "macos")))]
fn browser_command(url: &str) -> Command {
    let mut command = Command::new("xdg-open");
    command.arg(url);
    command
}
