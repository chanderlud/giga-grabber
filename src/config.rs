use crate::ProxyMode;
#[cfg(feature = "gui")]
pub(crate) use display::*;
#[cfg(feature = "gui")]
use iced::Theme;
#[cfg(feature = "gui")]
use iced::theme::Palette;
#[cfg(feature = "gui")]
use iced::theme::palette::*;
#[cfg(feature = "gui")]
use iced::{Color, color};
use log::error;
use serde::{Deserialize, Serialize};
use std::fmt::Display;
use std::fs::File;
use std::io;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

#[cfg(feature = "gui")]
mod display;
#[cfg(feature = "gui")]
mod migration;
pub(crate) mod proxies;

type Result<T> = std::result::Result<T, Error>;

pub(crate) const MIN_MAX_WORKERS: usize = 1;
pub(crate) const MAX_MAX_WORKERS: usize = 10;
pub(crate) const MIN_CONCURRENCY: usize = 1;
pub(crate) const MAX_CONCURRENCY: usize = 100;
pub(crate) const CONFIG_FILE: &str = "config.json";
/// Default of the CLI, and of the GUI up to version 1.5.0. Relative to the
/// directory the program was started in.
pub(crate) const DEFAULT_DOWNLOAD_DIR: &str = "downloads";

#[derive(Debug)]
pub(crate) enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    InvalidConfig(String),
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self {
            Self::Io(error) => write!(f, "IO error: {}", error),
            Self::Json(error) => write!(f, "JSON error: {}", error),
            Self::InvalidConfig(message) => write!(f, "Invalid config: {}", message),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Config {
    #[cfg(feature = "gui")]
    pub(crate) theme: String,
    #[cfg(feature = "gui")]
    #[serde(default = "default_check_for_updates")]
    pub(crate) check_for_updates: bool,
    /// On for new users. A config written without it keeps it off.
    #[cfg(feature = "gui")]
    #[serde(default)]
    pub(crate) persist_download_sessions: bool,
    /// Continue by itself after MEGA's bandwidth limit ends.
    #[cfg(feature = "gui")]
    #[serde(default = "default_resume_after_limit")]
    pub(crate) resume_after_limit: bool,
    #[cfg(feature = "gui")]
    #[serde(flatten)]
    pub(crate) layout: DownloadsLayout,
    /// Folder for new downloads. The default folder is used when missing.
    #[serde(default)]
    pub(crate) download_dir: Option<PathBuf>,
    pub(crate) max_workers: usize,
    pub(crate) concurrency_budget: usize,
    pub(crate) max_retries: u32,
    pub(crate) timeout: Duration,
    pub(crate) max_retry_delay: Duration,
    pub(crate) min_retry_delay: Duration,
    pub(crate) proxy_mode: ProxyMode,
    pub(crate) proxies: Vec<Url>,
}

// default options
impl Default for Config {
    fn default() -> Self {
        Self {
            #[cfg(feature = "gui")]
            theme: "Vanilla".to_string(),
            #[cfg(feature = "gui")]
            check_for_updates: default_check_for_updates(),
            #[cfg(feature = "gui")]
            persist_download_sessions: true,
            #[cfg(feature = "gui")]
            resume_after_limit: default_resume_after_limit(),
            #[cfg(feature = "gui")]
            layout: DownloadsLayout::default(),
            download_dir: None,
            max_workers: 10,
            concurrency_budget: 10,
            max_retries: 3,
            timeout: Duration::from_secs(20),
            max_retry_delay: Duration::from_secs(30),
            min_retry_delay: Duration::from_secs(10),
            proxy_mode: ProxyMode::None,
            proxies: Vec::new(),
        }
    }
}

impl Config {
    /// Loads the config from the data folder. On the first launch it is imported
    /// from the launch folder, or created when there is none.
    #[cfg(feature = "gui")]
    pub(crate) fn new(data_dir: &Path, launch_dir: &Path) -> (Self, Option<String>) {
        let config_path = data_dir.join(CONFIG_FILE);
        match Config::load(&config_path) {
            Ok(config) => (config, None),
            Err(Error::Io(ref io_error)) if io_error.kind() == ErrorKind::NotFound => {
                migration::migrate(launch_dir, data_dir)
                    .unwrap_or_else(|| (save_default(&config_path), None))
            }
            Err(load_error) => {
                error!("Failed to load config: {load_error}");

                if config_path.exists() {
                    let candidate = config_backup_path(&config_path);
                    if let Err(error) = std::fs::copy(&config_path, &candidate) {
                        error!("Failed to copy config file: {error}");
                    }
                }

                (
                    save_default(&config_path),
                    Some("Failed to load config from disk, applying default options".to_string()),
                )
            }
        }
    }

    /// load config from file if possible
    #[cfg(feature = "gui")]
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let mut config: Config = serde_json::from_reader(file)?;
        config.normalize();
        config.validate().map_err(Error::InvalidConfig)?;
        Ok(config)
    }

    /// save config to file
    #[cfg(feature = "gui")]
    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        let file = File::create(path)?;
        serde_json::to_writer_pretty(file, self)?;
        Ok(())
    }

    pub(crate) fn download_dir(&self) -> PathBuf {
        self.download_dir
            .clone()
            .unwrap_or_else(default_download_dir)
    }

    pub(crate) fn weighted_concurrency_budget(&self) -> usize {
        self.concurrency_budget
            .clamp(MIN_CONCURRENCY, MAX_CONCURRENCY)
    }

    pub(crate) fn max_workers_bounded(&self) -> usize {
        self.max_workers.clamp(MIN_MAX_WORKERS, MAX_MAX_WORKERS)
    }

    pub(crate) fn normalize(&mut self) {
        self.max_workers = self.max_workers_bounded();
        self.concurrency_budget = self.weighted_concurrency_budget();
    }

    pub(crate) fn validate(&self) -> std::result::Result<(), String> {
        if self.proxy_mode != ProxyMode::None && self.proxies.is_empty() {
            return Err("proxy_mode is enabled but no proxies are configured".to_string());
        }

        Ok(())
    }

    pub(crate) fn download_weight(size_bytes: u64) -> usize {
        const MB: u64 = 1024 * 1024;

        if size_bytes < 5 * MB {
            1
        } else if size_bytes < 20 * MB {
            2
        } else if size_bytes < 100 * MB {
            5
        } else {
            10
        }
    }

    #[cfg(feature = "gui")]
    pub(crate) fn get_theme(&self) -> Option<Theme> {
        use iced::theme::Base;

        if self.theme == "Vanilla" {
            static VANILLA_THEME: OnceLock<Theme> = OnceLock::new();
            return Some(VANILLA_THEME.get_or_init(build_vanilla_theme).clone());
        }

        Theme::ALL.iter().find(|t| t.name() == self.theme).cloned()
    }
}

#[cfg(feature = "gui")]
fn default_check_for_updates() -> bool {
    true
}

#[cfg(feature = "gui")]
fn default_resume_after_limit() -> bool {
    true
}

#[cfg(feature = "gui")]
fn build_vanilla_theme() -> Theme {
    Theme::custom_with_fn(
        "Vanilla",
        Palette {
            background: color!(3, 8, 28),
            text: Color::WHITE,
            // Ensure built-in Iced styles (e.g. `button::primary`, `button::warning`)
            // match the old UI colors.
            primary: color!(255, 48, 78),
            success: color!(0, 200, 100),
            warning: color!(255, 191, 83),
            danger: color!(255, 69, 0),
        },
        |_palette| Extended {
            background: Background {
                base: Pair {
                    color: color!(3, 8, 28),
                    text: Color::WHITE,
                },
                weakest: Pair {
                    color: color!(42, 42, 42),
                    text: Color::WHITE,
                },
                weaker: Pair {
                    color: color!(30, 30, 46),
                    text: Color::WHITE,
                },
                weak: Pair {
                    color: color!(50, 50, 66),
                    text: Color::WHITE,
                },
                neutral: Pair {
                    color: color!(46, 46, 46),
                    text: Color::WHITE,
                },
                strong: Pair {
                    color: color!(40, 40, 56),
                    text: Color::WHITE,
                },
                stronger: Pair {
                    color: color!(20, 20, 36),
                    text: Color::WHITE,
                },
                strongest: Pair {
                    color: color!(70, 70, 86),
                    text: Color::WHITE,
                },
            },
            primary: Primary {
                base: Pair {
                    color: color!(255, 68, 98),
                    text: Color::WHITE,
                },
                weak: Pair {
                    color: color!(0, 120, 212),
                    text: Color::WHITE,
                },
                strong: Pair {
                    color: color!(255, 48, 78),
                    text: Color::WHITE,
                },
            },
            secondary: Secondary {
                base: Pair {
                    color: color!(210, 210, 210),
                    text: color!(3, 8, 28),
                },
                weak: Pair {
                    color: color!(180, 180, 180),
                    text: color!(3, 8, 28),
                },
                strong: Pair {
                    color: color!(227, 227, 227),
                    text: color!(3, 8, 28),
                },
            },
            success: Success {
                base: Pair {
                    color: color!(0, 200, 100),
                    text: Color::WHITE,
                },
                weak: Pair {
                    color: color!(0, 180, 90),
                    text: Color::WHITE,
                },
                strong: Pair {
                    color: color!(0, 220, 110),
                    text: Color::WHITE,
                },
            },
            warning: Warning {
                base: Pair {
                    color: color!(255, 191, 83),
                    text: color!(3, 8, 28),
                },
                weak: Pair {
                    color: color!(255, 191, 83),
                    text: color!(3, 8, 28),
                },
                strong: Pair {
                    color: color!(255, 201, 103),
                    text: color!(3, 8, 28),
                },
            },
            danger: Danger {
                base: Pair {
                    color: color!(255, 69, 0),
                    text: Color::WHITE,
                },
                weak: Pair {
                    color: color!(255, 69, 0),
                    text: Color::WHITE,
                },
                strong: Pair {
                    color: color!(255, 69, 0),
                    text: Color::WHITE,
                },
            },
            is_dark: true,
        },
    )
}

struct Folders {
    data: PathBuf,
    downloads: PathBuf,
}

static FOLDERS: OnceLock<Folders> = OnceLock::new();

/// Sets where the app keeps its own files and, by default, downloads. For systems
/// that give each app its own storage. Call it before anything else in this crate.
pub fn set_folders(data: PathBuf, downloads: PathBuf) {
    // The folders of a running app stay the same.
    let _ = FOLDERS.set(Folders { data, downloads });
}

/// Folder for the config, the saved session and the log.
pub(crate) fn data_dir() -> PathBuf {
    if let Some(folders) = FOLDERS.get() {
        return folders.data.clone();
    }
    // Without a home folder, the files go where the app was started.
    dirs::data_local_dir().map_or_else(PathBuf::new, |folder| folder.join("giga-grabber"))
}

/// Folder for downloads when the user has not chosen one.
pub(crate) fn default_download_dir() -> PathBuf {
    if let Some(folders) = FOLDERS.get() {
        return folders.downloads.clone();
    }
    // Linux only names a download folder when the desktop has set one up.
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .unwrap_or_default()
        .join("Giga Grabber")
}

/// Creates a download folder when needed and checks that files can be saved in it.
pub(crate) fn prepare_download_dir(folder: &Path) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let probe = folder.join(format!(".giga-grabber-{}", std::process::id()));
    File::create_new(&probe)?;
    std::fs::remove_file(probe)
}

#[cfg(feature = "gui")]
fn config_backup_path(config_path: &Path) -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    config_path.with_file_name(format!("{CONFIG_FILE}.backup.{timestamp}"))
}

#[cfg(feature = "gui")]
fn save_default(config_path: &Path) -> Config {
    let mut config = Config::default();
    config.normalize();
    if let Err(save_error) = config.save(config_path) {
        error!("Failed to save default config: {save_error}",);
    }
    config
}

#[cfg(all(test, feature = "gui"))]
mod tests;
