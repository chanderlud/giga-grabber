use crate::app::host::{Host, Picked};
use iced::{Subscription, Task};
use native_dialog::FileDialogBuilder;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

impl Default for Host {
    fn default() -> Self {
        Self {
            open_url: open_url_in_browser,
            pick_folder: Some(pick_folder),
            pick_text_file: Some(pick_text_file),
            fonts: Vec::new,
            insets: Subscription::none,
            scroll_to_focused: Task::none,
            set_system_bars_dark: None,
            leave: None,
            report_transfers: None,
            system_downloads: None,
        }
    }
}

// The dialogs block, because macOS only shows them from the main thread.

fn pick_folder() -> Task<Picked<PathBuf>> {
    let picked = FileDialogBuilder::default()
        .open_single_dir()
        .show()
        .map_err(|error| format!("Failed to open the folder picker: {error}"));
    Task::done(picked)
}

fn pick_text_file() -> Task<Picked<Vec<u8>>> {
    let picked = FileDialogBuilder::default()
        .add_filter("Text File", ["txt"])
        .open_single_file()
        .show()
        .map_err(|error| format!("Failed to open the file picker: {error}"));
    Task::done(picked.and_then(|path| {
        path.map(fs::read)
            .transpose()
            .map_err(|error| format!("Failed to open file: {error}"))
    }))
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
