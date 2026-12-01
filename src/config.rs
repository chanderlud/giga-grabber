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
    #[cfg(feature = "gui")]
    #[serde(flatten)]
    pub(crate) layout: DownloadsLayout,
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
            layout: DownloadsLayout::default(),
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
mod tests {
    use super::{Config, DownloadsLayout, GraphPlacement, GraphStyle, GraphWindow};

    #[test]
    fn display_preferences_default_to_visible() {
        let config = Config::default();

        assert_eq!(config.layout, DownloadsLayout::default());
        assert!(config.layout.show_progress_bars);
        assert!(config.layout.show_download_sizes);
        assert!(config.layout.show_error_log);
        assert!(!config.layout.graphs.enabled);
    }

    #[test]
    fn legacy_config_missing_display_preferences_defaults_to_visible() {
        let mut legacy_config = serde_json::to_value(Config::default()).unwrap();
        let fields = legacy_config.as_object_mut().unwrap();
        for key in [
            "show_progress_bars",
            "show_download_sizes",
            "show_download_speeds",
            "show_download_controls",
            "show_bulk_controls",
            "show_data_used",
            "show_error_log",
            "compact_downloads",
            "graphs",
        ] {
            assert!(fields.remove(key).is_some(), "{key} is not a top-level key");
        }

        let config: Config = serde_json::from_value(legacy_config).unwrap();

        assert_eq!(config.layout, DownloadsLayout::default());
    }

    #[test]
    fn v1_3_config_with_hidden_sizes_keeps_its_choice_and_gains_new_defaults() {
        // config.json as written by Giga Grabber 1.3.7, before the layout and graph options.
        let config: Config = serde_json::from_str(
            r#"{
                "theme": "Dracula",
                "check_for_updates": false,
                "persist_download_sessions": true,
                "show_progress_bars": true,
                "show_download_sizes": false,
                "max_workers": 4,
                "concurrency_budget": 25,
                "max_retries": 5,
                "timeout": { "secs": 20, "nanos": 0 },
                "max_retry_delay": { "secs": 30, "nanos": 0 },
                "min_retry_delay": { "secs": 10, "nanos": 0 },
                "proxy_mode": "None",
                "proxies": []
            }"#,
        )
        .unwrap();

        assert_eq!(config.theme, "Dracula");
        assert_eq!(config.max_workers, 4);
        assert!(config.layout.show_progress_bars);
        assert!(!config.layout.show_download_sizes);
        assert!(config.layout.show_download_speeds);
        assert!(config.layout.show_error_log);
        assert!(!config.layout.graphs.enabled);
    }

    #[test]
    fn partial_graph_settings_fill_in_missing_fields() {
        let mut value = serde_json::to_value(Config::default()).unwrap();
        value["graphs"] = serde_json::json!({ "enabled": true, "style": "Bars" });

        let config: Config = serde_json::from_value(value).unwrap();

        assert!(config.layout.graphs.enabled);
        assert_eq!(config.layout.graphs.style, GraphStyle::Bars);
        assert_eq!(config.layout.graphs.window, GraphWindow::OneMinute);
        assert!(config.layout.graphs.show_throughput);
    }

    #[test]
    fn disabled_display_preferences_round_trip() {
        let mut config = Config::default();
        config.layout.show_progress_bars = false;
        config.layout.show_download_sizes = false;
        config.layout.show_error_log = false;
        config.layout.compact_downloads = true;
        config.layout.graphs.enabled = true;
        config.layout.graphs.style = GraphStyle::Line;
        config.layout.graphs.window = GraphWindow::FiveMinutes;
        config.layout.graphs.placement = GraphPlacement::AboveDownloads;
        let expected = config.layout;

        let config: Config = serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();

        assert_eq!(config.layout, expected);
    }

    #[test]
    fn unknown_graph_style_is_rejected() {
        let mut value = serde_json::to_value(Config::default()).unwrap();
        value["graphs"] = serde_json::json!({ "style": "Pie" });

        assert!(serde_json::from_value::<Config>(value).is_err());
    }
}
