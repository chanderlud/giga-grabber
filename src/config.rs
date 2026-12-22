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
#[cfg(feature = "gui")]
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

#[cfg(feature = "gui")]
mod display;

type Result<T> = std::result::Result<T, Error>;

pub(crate) const MIN_MAX_WORKERS: usize = 1;
pub(crate) const MAX_MAX_WORKERS: usize = 10;
pub(crate) const MIN_CONCURRENCY: usize = 1;
pub(crate) const MAX_CONCURRENCY: usize = 100;
/// Relative to the directory the app was started in.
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
            persist_download_sessions: false,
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
    pub(crate) fn new() -> (Self, Option<String>) {
        match Config::load() {
            Ok(config) => (config, None),
            Err(Error::Io(ref io_error)) if io_error.kind() == ErrorKind::NotFound => {
                // expected on first launch: create & persist defaults
                (save_default(), None)
            }
            Err(load_error) => {
                error!("Failed to load config: {load_error}");

                let config_path = Path::new("config.json");
                if config_path.exists() {
                    let candidate = config_backup_path();
                    if let Err(error) = std::fs::copy(config_path, &candidate) {
                        error!("Failed to copy config file: {error}");
                    }
                }

                (
                    save_default(),
                    Some("Failed to load config from disk, applying default options".to_string()),
                )
            }
        }
    }

    /// load config from file if possible
    fn load() -> Result<Self> {
        let path = Path::new("config.json");
        let file = File::open(path)?;
        let mut config: Config = serde_json::from_reader(file)?;
        config.normalize();
        config.validate().map_err(Error::InvalidConfig)?;
        Ok(config)
    }

    /// save config to file
    pub(crate) fn save(&self) -> Result<()> {
        let path = Path::new("config.json");
        let file = File::create(path)?;
        serde_json::to_writer_pretty(file, self)?;
        Ok(())
    }

    pub(crate) fn download_dir(&self) -> &Path {
        self.download_dir
            .as_deref()
            .unwrap_or(Path::new(DEFAULT_DOWNLOAD_DIR))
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

/// Creates a download folder when needed and checks that files can be saved in it.
pub(crate) fn prepare_download_dir(folder: &Path) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let probe = folder.join(format!(".giga-grabber-{}", std::process::id()));
    File::create_new(&probe)?;
    std::fs::remove_file(probe)
}

fn config_backup_path() -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    PathBuf::from(format!("config.json.backup.{}", timestamp))
}

fn save_default() -> Config {
    let mut config = Config::default();
    config.normalize();
    if let Err(save_error) = config.save() {
        error!("Failed to save default config: {save_error}",);
    }
    config
}

#[cfg(all(test, feature = "gui"))]
mod tests;
