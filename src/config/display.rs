use serde::{Deserialize, Serialize};
use std::fmt::{self, Display};

/// Downloads page layout preferences.
///
/// Every field defaults to the classic Giga Grabber layout so configs written
/// before a preference existed keep the original UI. The struct is flattened
/// into the config file, which keeps the older top-level show_progress_bars and
/// show_download_sizes keys readable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DownloadsLayout {
    pub(crate) show_progress_bars: bool,
    pub(crate) show_download_sizes: bool,
    pub(crate) show_download_speeds: bool,
    pub(crate) show_download_controls: bool,
    pub(crate) show_bulk_controls: bool,
    pub(crate) show_data_used: bool,
    pub(crate) show_error_log: bool,
    pub(crate) compact_downloads: bool,
    pub(crate) graphs: GraphSettings,
}

impl Default for DownloadsLayout {
    fn default() -> Self {
        Self {
            show_progress_bars: true,
            show_download_sizes: true,
            show_download_speeds: true,
            show_download_controls: true,
            show_bulk_controls: true,
            show_data_used: true,
            show_error_log: true,
            compact_downloads: false,
            graphs: GraphSettings::default(),
        }
    }
}

impl DownloadsLayout {
    pub(crate) fn is_enabled(&self, toggle: LayoutToggle) -> bool {
        match toggle {
            LayoutToggle::ProgressBars => self.show_progress_bars,
            LayoutToggle::DownloadSizes => self.show_download_sizes,
            LayoutToggle::DownloadSpeeds => self.show_download_speeds,
            LayoutToggle::DownloadControls => self.show_download_controls,
            LayoutToggle::BulkControls => self.show_bulk_controls,
            LayoutToggle::DataUsed => self.show_data_used,
            LayoutToggle::ErrorLog => self.show_error_log,
            LayoutToggle::CompactDownloads => self.compact_downloads,
            LayoutToggle::Graphs => self.graphs.enabled,
            LayoutToggle::ThroughputGraph => self.graphs.show_throughput,
            LayoutToggle::RequestsGraph => self.graphs.show_requests,
            LayoutToggle::ActiveDownloadsGraph => self.graphs.show_active_downloads,
            LayoutToggle::GraphGrid => self.graphs.show_grid,
            LayoutToggle::SmoothGraphs => self.graphs.smooth,
        }
    }

    pub(crate) fn set(&mut self, toggle: LayoutToggle, enabled: bool) {
        let field = match toggle {
            LayoutToggle::ProgressBars => &mut self.show_progress_bars,
            LayoutToggle::DownloadSizes => &mut self.show_download_sizes,
            LayoutToggle::DownloadSpeeds => &mut self.show_download_speeds,
            LayoutToggle::DownloadControls => &mut self.show_download_controls,
            LayoutToggle::BulkControls => &mut self.show_bulk_controls,
            LayoutToggle::DataUsed => &mut self.show_data_used,
            LayoutToggle::ErrorLog => &mut self.show_error_log,
            LayoutToggle::CompactDownloads => &mut self.compact_downloads,
            LayoutToggle::Graphs => &mut self.graphs.enabled,
            LayoutToggle::ThroughputGraph => &mut self.graphs.show_throughput,
            LayoutToggle::RequestsGraph => &mut self.graphs.show_requests,
            LayoutToggle::ActiveDownloadsGraph => &mut self.graphs.show_active_downloads,
            LayoutToggle::GraphGrid => &mut self.graphs.show_grid,
            LayoutToggle::SmoothGraphs => &mut self.graphs.smooth,
        };
        *field = enabled;
    }

    /// Applies a preset's visibility choices while keeping the user's graph
    /// styling (style, window, height, placement, colors).
    pub(crate) fn apply_preset(&mut self, preset: LayoutPreset) {
        *self = self.with_preset(preset);
    }

    /// Returns the preset that the current visibility choices match, if any.
    pub(crate) fn matching_preset(&self) -> Option<LayoutPreset> {
        LayoutPreset::ALL
            .into_iter()
            .find(|preset| self.with_preset(*preset) == *self)
    }

    fn with_preset(&self, preset: LayoutPreset) -> Self {
        let graphs = GraphSettings {
            enabled: false,
            show_throughput: true,
            show_requests: true,
            show_active_downloads: false,
            ..self.graphs
        };

        match preset {
            LayoutPreset::Classic => Self {
                graphs,
                ..Self::default()
            },
            LayoutPreset::Minimal => Self {
                show_progress_bars: true,
                show_download_sizes: false,
                show_download_speeds: true,
                show_download_controls: false,
                show_bulk_controls: true,
                show_data_used: false,
                show_error_log: false,
                compact_downloads: true,
                graphs,
            },
            LayoutPreset::Dashboard => Self {
                graphs: GraphSettings {
                    enabled: true,
                    show_active_downloads: true,
                    ..graphs
                },
                ..Self::default()
            },
        }
    }
}

/// A single on/off downloads page preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutToggle {
    ProgressBars,
    DownloadSizes,
    DownloadSpeeds,
    DownloadControls,
    BulkControls,
    DataUsed,
    ErrorLog,
    CompactDownloads,
    Graphs,
    ThroughputGraph,
    RequestsGraph,
    ActiveDownloadsGraph,
    GraphGrid,
    SmoothGraphs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutPreset {
    /// The original Giga Grabber downloads page.
    Classic,
    /// Names, progress, and speed only.
    Minimal,
    /// Everything, including live graphs.
    Dashboard,
}

impl LayoutPreset {
    pub(crate) const ALL: [Self; 3] = [Self::Classic, Self::Minimal, Self::Dashboard];

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Classic => "The original layout",
            Self::Minimal => "Name, progress, speed",
            Self::Dashboard => "Everything plus graphs",
        }
    }
}

impl Display for LayoutPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Classic => "Classic",
            Self::Minimal => "Minimal",
            Self::Dashboard => "Dashboard",
        })
    }
}

/// Live transfer graph preferences. Graphs are off by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct GraphSettings {
    pub(crate) enabled: bool,
    pub(crate) show_throughput: bool,
    pub(crate) show_requests: bool,
    pub(crate) show_active_downloads: bool,
    pub(crate) style: GraphStyle,
    pub(crate) window: GraphWindow,
    pub(crate) height: GraphHeight,
    pub(crate) placement: GraphPlacement,
    pub(crate) colors: GraphColors,
    pub(crate) show_grid: bool,
    pub(crate) smooth: bool,
}

impl Default for GraphSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_throughput: true,
            show_requests: true,
            show_active_downloads: false,
            style: GraphStyle::Area,
            window: GraphWindow::OneMinute,
            height: GraphHeight::Medium,
            placement: GraphPlacement::BelowDownloads,
            colors: GraphColors::Multicolor,
            show_grid: true,
            smooth: true,
        }
    }
}

impl GraphSettings {
    pub(crate) fn shows_any_metric(&self) -> bool {
        self.show_throughput || self.show_requests || self.show_active_downloads
    }
}

macro_rules! choice_enum {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        impl $name {
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant),+];
        }

        impl Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(match self {
                    $(Self::$variant => $label),+
                })
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum GraphStyle {
    Line,
    Area,
    Bars,
}

choice_enum!(GraphStyle {
    Line => "Line",
    Area => "Filled area",
    Bars => "Bars",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum GraphWindow {
    ThirtySeconds,
    OneMinute,
    TwoMinutes,
    FiveMinutes,
}

choice_enum!(GraphWindow {
    ThirtySeconds => "30 seconds",
    OneMinute => "1 minute",
    TwoMinutes => "2 minutes",
    FiveMinutes => "5 minutes",
});

impl GraphWindow {
    /// The number of one-second samples shown by this window.
    pub(crate) fn seconds(self) -> usize {
        match self {
            Self::ThirtySeconds => 30,
            Self::OneMinute => 60,
            Self::TwoMinutes => 120,
            Self::FiveMinutes => 300,
        }
    }

    pub(crate) fn short_label(self) -> &'static str {
        match self {
            Self::ThirtySeconds => "30s",
            Self::OneMinute => "1m",
            Self::TwoMinutes => "2m",
            Self::FiveMinutes => "5m",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum GraphHeight {
    Small,
    Medium,
    Large,
}

choice_enum!(GraphHeight {
    Small => "Small",
    Medium => "Medium",
    Large => "Large",
});

impl GraphHeight {
    pub(crate) fn pixels(self) -> f32 {
        match self {
            Self::Small => 44.0,
            Self::Medium => 72.0,
            Self::Large => 112.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum GraphPlacement {
    AboveDownloads,
    BelowDownloads,
}

choice_enum!(GraphPlacement {
    AboveDownloads => "Above list",
    BelowDownloads => "Below list",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum GraphColors {
    /// Every graph uses the theme's primary color.
    Accent,
    /// Each metric gets its own palette color.
    Multicolor,
}

choice_enum!(GraphColors {
    Accent => "Theme accent",
    Multicolor => "Multicolor",
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_is_the_classic_preset_with_graphs_off() {
        let layout = DownloadsLayout::default();

        assert_eq!(layout.matching_preset(), Some(LayoutPreset::Classic));
        assert!(!layout.graphs.enabled);
    }

    #[test]
    fn presets_keep_graph_styling_and_are_recognized_after_applying() {
        let mut layout = DownloadsLayout::default();
        layout.graphs.style = GraphStyle::Bars;
        layout.graphs.window = GraphWindow::FiveMinutes;
        layout.graphs.colors = GraphColors::Accent;

        layout.apply_preset(LayoutPreset::Dashboard);
        assert_eq!(layout.matching_preset(), Some(LayoutPreset::Dashboard));
        assert!(layout.graphs.enabled && layout.graphs.show_active_downloads);
        assert_eq!(layout.graphs.style, GraphStyle::Bars);
        assert_eq!(layout.graphs.window, GraphWindow::FiveMinutes);
        assert_eq!(layout.graphs.colors, GraphColors::Accent);

        layout.apply_preset(LayoutPreset::Minimal);
        assert_eq!(layout.matching_preset(), Some(LayoutPreset::Minimal));
        assert!(!layout.show_error_log && !layout.show_download_controls);
        assert!(layout.compact_downloads);
        assert!(!layout.graphs.enabled);
    }

    #[test]
    fn a_hand_tuned_layout_matches_no_preset() {
        let mut layout = DownloadsLayout::default();
        layout.set(LayoutToggle::DataUsed, false);

        assert_eq!(layout.matching_preset(), None);
        assert!(!layout.is_enabled(LayoutToggle::DataUsed));
    }

    #[test]
    fn every_toggle_changes_only_its_own_preference() {
        let toggles = [
            LayoutToggle::ProgressBars,
            LayoutToggle::DownloadSizes,
            LayoutToggle::DownloadSpeeds,
            LayoutToggle::DownloadControls,
            LayoutToggle::BulkControls,
            LayoutToggle::DataUsed,
            LayoutToggle::ErrorLog,
            LayoutToggle::CompactDownloads,
            LayoutToggle::Graphs,
            LayoutToggle::ThroughputGraph,
            LayoutToggle::RequestsGraph,
            LayoutToggle::ActiveDownloadsGraph,
            LayoutToggle::GraphGrid,
            LayoutToggle::SmoothGraphs,
        ];

        for toggle in toggles {
            let mut layout = DownloadsLayout::default();
            let original = layout.is_enabled(toggle);
            layout.set(toggle, !original);
            assert_eq!(layout.is_enabled(toggle), !original, "{toggle:?}");
            let changed = toggles
                .iter()
                .filter(|other| {
                    layout.is_enabled(**other) != DownloadsLayout::default().is_enabled(**other)
                })
                .count();
            assert_eq!(changed, 1, "{toggle:?} changed other preferences");
        }
    }
}
