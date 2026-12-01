use crate::ProxyMode;
use crate::app::MONOSPACE;
use crate::app::components::metric_graph;
use crate::app::helpers::{UrlStatus, pad_usize};
use crate::app::screens::X_ICON;
use crate::app::styles;
use crate::config::{
    Config, GraphColors, GraphHeight, GraphPlacement, GraphStyle, GraphWindow, LayoutPreset,
    LayoutToggle, MAX_CONCURRENCY, MAX_MAX_WORKERS, MIN_CONCURRENCY, MIN_MAX_WORKERS,
};
use iced::alignment::{Horizontal, Vertical};
use iced::widget::{
    Column, Row, button, checkbox, container, pick_list, scrollable, slider, space, svg, text,
    text_input,
};
use iced::{Alignment, Element, Length, Theme};
use native_dialog::FileDialogBuilder;
use num_traits::cast::ToPrimitive;
use std::borrow::Cow;
use std::io::Read;
use std::ops::RangeInclusive;
use std::time::Duration;
use url::Url;

const SETTINGS_CONTENT_MAX_WIDTH: f32 = 350.0;

#[derive(Clone)]
pub(crate) struct Settings {
    pub(crate) config: Config,
    pub(crate) rebuild_available: bool,
    proxy_input: String,
    theme_options: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    SettingsSlider((usize, f64)),
    SaveConfig,
    ResetConfig,
    ThemeChanged(String),
    ProxyModeChanged(ProxyMode),
    ProxyUrlChanged(String),
    AddProxies,
    RemoveProxy(usize),
    RebuildMega,
    CheckForUpdatesChanged(bool),
    PersistDownloadSessionsChanged(bool),
    LayoutToggled(LayoutToggle, bool),
    LayoutPresetSelected(LayoutPreset),
    GraphStyleChanged(GraphStyle),
    GraphWindowChanged(GraphWindow),
    GraphHeightChanged(GraphHeight),
    GraphPlacementChanged(GraphPlacement),
    GraphColorsChanged(GraphColors),
    CheckForUpdates,
}

pub(crate) enum Action {
    None,
    ConfigSaved,
    RebuildRequired(Config),
    ShowError(String),
    CheckForUpdates,
}

impl Settings {
    pub(crate) fn new(config: Config) -> Self {
        let mut themes = vec!["Vanilla".to_string(), "System".to_string()];
        themes.extend(Theme::ALL.iter().map(|t| t.to_string()));

        let mut settings = Self {
            rebuild_available: false,
            config,
            proxy_input: String::new(),
            theme_options: themes,
        };

        // Preserve single-proxy input state when reconstructing Settings from an existing config.
        if settings.config.proxy_mode == ProxyMode::Single && !settings.config.proxies.is_empty() {
            settings.proxy_input = settings.config.proxies[0].to_string();
        }

        settings
    }

    pub(crate) fn set_rebuild_available(&mut self, flag: bool) {
        self.rebuild_available = flag;
    }

    pub(crate) fn update(&mut self, message: Message) -> Action {
        // handle proxy input validation in one place
        if matches!(message, Message::SaveConfig | Message::RebuildMega)
            && self.config.proxy_mode == ProxyMode::Single
        {
            let config_proxy = self.config.proxies.first().map(|p| p.to_string());
            if self.config.proxies.is_empty()
                || config_proxy.as_deref() != Some(self.proxy_input.as_str())
            {
                if let Ok(proxy) = Url::parse(&self.proxy_input) {
                    self.config.proxies = vec![proxy];
                } else {
                    return Action::ShowError("Invalid proxy URL".to_string());
                }
            }
        }

        match message {
            Message::SettingsSlider((index, value)) => {
                match index {
                    0 => {
                        if let Some(value) = value.to_usize() {
                            self.config.max_workers = value;
                        }
                    }
                    1 => {
                        if let Some(value) = value.to_usize() {
                            self.config.concurrency_budget = value;
                        }
                    }
                    2 => {
                        if let Some(value) = value.to_u64() {
                            self.config.timeout = Duration::from_millis(value);
                        }
                    }
                    3 => {
                        if let Some(value) = value.to_u32() {
                            self.config.max_retries = value;
                        }
                    }
                    4 => {
                        if let Some(value) = value.to_u64() {
                            self.config.min_retry_delay = Duration::from_millis(value);
                        }
                    }
                    5 => {
                        if let Some(value) = value.to_u64() {
                            self.config.max_retry_delay = Duration::from_millis(value);
                        }
                    }
                    _ => unreachable!(),
                }

                self.rebuild_available = true;
                Action::None
            }
            Message::SaveConfig => {
                self.config.normalize();
                if let Err(message) = self.config.validate() {
                    Action::ShowError(message)
                } else if let Err(error) = self.config.save() {
                    Action::ShowError(format!("Failed to save configuration: {}", error))
                } else {
                    Action::ConfigSaved
                }
            }
            Message::ResetConfig => {
                self.config = Config::default();
                self.rebuild_available = true;
                Action::None
            }
            Message::ThemeChanged(theme) => {
                self.config.theme = theme;
                Action::None
            }
            Message::CheckForUpdatesChanged(check_for_updates) => {
                self.config.check_for_updates = check_for_updates;
                Action::None
            }
            Message::PersistDownloadSessionsChanged(enabled) => {
                self.config.persist_download_sessions = enabled;
                Action::None
            }
            Message::LayoutToggled(toggle, enabled) => {
                self.config.layout.set(toggle, enabled);
                Action::None
            }
            Message::LayoutPresetSelected(preset) => {
                self.config.layout.apply_preset(preset);
                Action::None
            }
            Message::GraphStyleChanged(style) => {
                self.config.layout.graphs.style = style;
                Action::None
            }
            Message::GraphWindowChanged(window) => {
                self.config.layout.graphs.window = window;
                Action::None
            }
            Message::GraphHeightChanged(height) => {
                self.config.layout.graphs.height = height;
                Action::None
            }
            Message::GraphPlacementChanged(placement) => {
                self.config.layout.graphs.placement = placement;
                Action::None
            }
            Message::GraphColorsChanged(colors) => {
                self.config.layout.graphs.colors = colors;
                Action::None
            }
            Message::ProxyModeChanged(proxy_mode) => {
                if proxy_mode == ProxyMode::Single {
                    self.config.proxies.truncate(1);
                    if let Some(proxy) = self.config.proxies.first() {
                        self.proxy_input = proxy.to_string();
                    }
                } else if proxy_mode == ProxyMode::None {
                    self.config.proxies.clear();
                    self.proxy_input.clear();
                }
                self.config.proxy_mode = proxy_mode;
                self.rebuild_available = true;
                Action::None
            }
            Message::ProxyUrlChanged(value) => {
                self.proxy_input = value;
                self.rebuild_available = true;
                Action::None
            }
            Message::AddProxies => {
                if let Some(file_path) = FileDialogBuilder::default()
                    .add_filter("Text File", ["txt"])
                    .open_single_file()
                    .location
                {
                    match std::fs::File::open(file_path) {
                        Ok(mut file) => {
                            let mut contents = String::new();
                            file.read_to_string(&mut contents).unwrap();

                            let mut any_added = false;
                            for line in contents.lines() {
                                if let Ok(url) = Url::parse(line) {
                                    self.config.proxies.push(url);
                                    any_added = true;
                                }
                            }

                            if any_added {
                                self.rebuild_available = true;
                            }
                        }
                        Err(error) => {
                            return Action::ShowError(format!("Failed to open file: {}", error));
                        }
                    }
                }

                Action::None
            }
            Message::RemoveProxy(index) => {
                self.config.proxies.remove(index);
                self.rebuild_available = true;
                Action::None
            }
            Message::RebuildMega => {
                self.config.normalize();
                if let Err(message) = self.config.validate() {
                    Action::ShowError(message)
                } else {
                    Action::RebuildRequired(self.config.clone())
                }
            }
            Message::CheckForUpdates => Action::CheckForUpdates,
        }
    }

    pub(crate) fn view(&self) -> Element<'_, Message> {
        let mut apply_button = button(" Apply ").style(styles::button::primary);

        if self.rebuild_available {
            apply_button = apply_button.on_press(Message::RebuildMega);
        }

        let network_settings = Column::new()
            .spacing(8)
            .push(text("Network").size(20))
            .push(self.settings_slider(
                0,
                self.config.max_workers,
                MIN_MAX_WORKERS as f64..=MAX_MAX_WORKERS as f64,
                "Max Workers:",
            ))
            .push(self.settings_slider(
                1,
                self.config.concurrency_budget,
                MIN_CONCURRENCY as f64..=MAX_CONCURRENCY as f64,
                "Concurrency Budget:",
            ))
            .push(self.settings_slider(
                2,
                self.config.timeout.as_millis() as usize,
                100_f64..=60000_f64,
                "Timeout:",
            ))
            .push(self.settings_slider(
                3,
                self.config.max_retries as usize,
                1_f64..=10_f64,
                "Max retries:",
            ))
            .push(self.settings_slider(
                4,
                self.config.min_retry_delay.as_millis() as usize,
                100_f64..=self.config.max_retry_delay.as_millis() as f64,
                "Min Retry delay:",
            ))
            .push(self.settings_slider(
                5,
                self.config.max_retry_delay.as_millis() as usize,
                self.config.min_retry_delay.as_millis() as f64..=60000_f64,
                "Max Retry delay:",
            ))
            .push(self.settings_picklist(
                "Proxy Mode",
                &ProxyMode::ALL[..],
                Some(self.config.proxy_mode),
                Message::ProxyModeChanged,
            ))
            .push(self.proxy_selector());

        let general_settings = Column::new()
            .spacing(8)
            .push(text("General").size(20))
            .push(self.settings_checkbox(
                "Restore downloads after closing",
                self.config.persist_download_sessions,
                Message::PersistDownloadSessionsChanged,
            ))
            .push(self.settings_checkbox(
                "Automatically check for updates",
                self.config.check_for_updates,
                Message::CheckForUpdatesChanged,
            ))
            .push(
                Row::new()
                    .height(Length::Fixed(30_f32))
                    .push(space::horizontal())
                    .push(
                        button("Check for updates")
                            .width(Length::Fixed(170_f32))
                            .style(styles::button::primary)
                            .on_press(Message::CheckForUpdates),
                    ),
            );

        let ui_customization = Column::new()
            .spacing(8)
            .push(text("UI Customization").size(20))
            .push(
                Row::new()
                    .height(Length::Fixed(30_f32))
                    .push(space::horizontal().width(Length::Fixed(8_f32)))
                    .push(text("Theme").align_y(Vertical::Center).height(Length::Fill))
                    .push(space::horizontal())
                    .push(
                        pick_list(
                            self.theme_options.clone(),
                            Some(self.config.theme.clone()),
                            Message::ThemeChanged,
                        )
                        .width(Length::Fixed(170_f32))
                        .style(styles::pick_list::default),
                    ),
            );

        container(
            Column::new()
                .width(Length::Fill)
                .height(Length::Fill)
                .spacing(10)
                .push(
                    scrollable(
                        Column::new().width(Length::Fill).spacing(16).push(
                            container(
                                Column::new()
                                    .width(Length::Fill)
                                    .push(network_settings)
                                    .push(general_settings)
                                    .push(ui_customization)
                                    .push(self.downloads_page_settings())
                                    .push(self.graph_settings()),
                            )
                            .width(Length::Fill)
                            .max_width(SETTINGS_CONTENT_MAX_WIDTH),
                        ),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill),
                )
                .push(
                    Row::new()
                        .push(space::horizontal().width(Length::Fixed(8_f32)))
                        .push(
                            button(" Save ")
                                .style(styles::button::primary)
                                .on_press(Message::SaveConfig),
                        )
                        .push(space::horizontal().width(Length::Fixed(10_f32)))
                        .push(apply_button)
                        .push(space::horizontal().width(Length::Fixed(10_f32)))
                        .push(
                            button(" Reset ")
                                .style(styles::button::warning)
                                .on_press(Message::ResetConfig),
                        ),
                ),
        )
        .into()
    }

    fn downloads_page_settings(&self) -> Element<'_, Message> {
        let active_preset = self.config.layout.matching_preset();
        let presets = LayoutPreset::ALL.into_iter().fold(
            Row::new().spacing(6).align_y(Alignment::Center),
            |row, preset| {
                row.push(
                    button(text(preset.to_string()).align_x(Horizontal::Center))
                        .width(Length::Fixed(82_f32))
                        .style(styles::button::chip(active_preset == Some(preset)))
                        .on_press(Message::LayoutPresetSelected(preset)),
                )
            },
        );

        [
            ("Progress bars", LayoutToggle::ProgressBars),
            ("Download sizes", LayoutToggle::DownloadSizes),
            ("Transfer speeds", LayoutToggle::DownloadSpeeds),
            ("Pause and cancel buttons", LayoutToggle::DownloadControls),
            ("Pause All and Cancel All", LayoutToggle::BulkControls),
            ("Data used counter", LayoutToggle::DataUsed),
            ("Error log", LayoutToggle::ErrorLog),
            ("Compact rows", LayoutToggle::CompactDownloads),
        ]
        .into_iter()
        .fold(
            Column::new()
                .spacing(8)
                .push(text("Downloads Page").size(20))
                .push(
                    Row::new()
                        .height(Length::Fixed(30_f32))
                        .align_y(Alignment::Center)
                        .push(space::horizontal().width(Length::Fixed(8_f32)))
                        .push(text("Preset"))
                        .push(space::horizontal())
                        .push(presets),
                ),
            |column, (label, toggle)| column.push(self.layout_checkbox(label, toggle)),
        )
        .into()
    }

    fn graph_settings(&self) -> Element<'_, Message> {
        let graphs = self.config.layout.graphs;
        let mut column = Column::new()
            .spacing(8)
            .push(text("Graphs").size(20))
            .push(self.layout_checkbox("Show live graphs", LayoutToggle::Graphs));

        if !graphs.enabled {
            return column.into();
        }

        column = column
            .push(self.layout_checkbox("Throughput", LayoutToggle::ThroughputGraph))
            .push(self.layout_checkbox("Requests per second", LayoutToggle::RequestsGraph))
            .push(self.layout_checkbox("Active downloads", LayoutToggle::ActiveDownloadsGraph))
            .push(self.settings_picklist(
                "Style",
                GraphStyle::ALL,
                Some(graphs.style),
                Message::GraphStyleChanged,
            ))
            .push(self.settings_picklist(
                "Time window",
                GraphWindow::ALL,
                Some(graphs.window),
                Message::GraphWindowChanged,
            ))
            .push(self.settings_picklist(
                "Height",
                GraphHeight::ALL,
                Some(graphs.height),
                Message::GraphHeightChanged,
            ))
            .push(self.settings_picklist(
                "Placement",
                GraphPlacement::ALL,
                Some(graphs.placement),
                Message::GraphPlacementChanged,
            ))
            .push(self.settings_picklist(
                "Colors",
                GraphColors::ALL,
                Some(graphs.colors),
                Message::GraphColorsChanged,
            ))
            .push(self.layout_checkbox("Grid lines", LayoutToggle::GraphGrid))
            .push(self.layout_checkbox("Smooth lines", LayoutToggle::SmoothGraphs));

        if graphs.shows_any_metric() {
            column = column.push(
                Column::new()
                    .spacing(6)
                    .padding([4, 0])
                    .push(
                        Row::new()
                            .push(space::horizontal().width(Length::Fixed(8_f32)))
                            .push(text("Preview").size(13)),
                    )
                    .push(metric_graph::preview_graphs(graphs)),
            );
        }

        column.into()
    }

    fn layout_checkbox<'a>(&self, label: &'a str, toggle: LayoutToggle) -> Element<'a, Message> {
        self.settings_checkbox(
            label,
            self.config.layout.is_enabled(toggle),
            move |enabled| Message::LayoutToggled(toggle, enabled),
        )
    }

    fn settings_slider<'a>(
        &self,
        index: usize,
        value: usize,
        range: RangeInclusive<f64>,
        label: &'a str,
    ) -> Element<'a, Message> {
        Row::new()
            .height(Length::Fixed(30_f32))
            .push(space::horizontal().width(Length::Fixed(8_f32)))
            .push(text(label).align_y(Vertical::Center).height(Length::Fill))
            .push(space::horizontal())
            .push(
                text(pad_usize(value).replace('0', "O"))
                    .font(MONOSPACE)
                    .align_y(Vertical::Center)
                    .height(Length::Fill)
                    .size(20),
            )
            .push(space::horizontal().width(Length::Fixed(10_f32)))
            .push(
                slider(range, value as f64, move |value| {
                    Message::SettingsSlider((index, value))
                })
                .width(Length::Fixed(130_f32))
                .height(30)
                .style(styles::slider::slider_style),
            )
            .into()
    }

    fn settings_picklist<'a, T>(
        &self,
        label: &'a str,
        options: impl Into<Cow<'a, [T]>> + std::borrow::Borrow<[T]> + 'a,
        selected: Option<T>,
        message: fn(T) -> Message,
    ) -> Element<'a, Message>
    where
        T: ToString + Eq + Clone + 'static,
        [T]: ToOwned<Owned = Vec<T>>,
    {
        Row::new()
            .height(Length::Fixed(30_f32))
            .push(space::horizontal().width(Length::Fixed(8_f32)))
            .push(text(label).align_y(Vertical::Center).height(Length::Fill))
            .push(space::horizontal())
            .push(
                pick_list(options, selected, message)
                    .width(Length::Fixed(170_f32))
                    .style(styles::pick_list::default),
            )
            .into()
    }

    fn settings_checkbox<'a>(
        &self,
        label: &'a str,
        is_checked: bool,
        on_toggle: impl Fn(bool) -> Message + 'a,
    ) -> Element<'a, Message> {
        Row::new()
            .height(Length::Fixed(30_f32))
            .align_y(Alignment::Center)
            .push(space::horizontal().width(Length::Fixed(8_f32)))
            .push(text(label).align_y(Vertical::Center).height(Length::Fill))
            .push(space::horizontal())
            .push(checkbox(is_checked).on_toggle(on_toggle))
            .into()
    }

    fn proxy_selector(&self) -> Element<'_, Message> {
        let mut column = Column::new();

        if self.config.proxy_mode == ProxyMode::Random {
            let mut proxy_display = Column::new().width(Length::Fill);

            for (index, proxy) in self.config.proxies.iter().enumerate() {
                proxy_display = proxy_display.push(
                    container(
                        Row::new()
                            .padding(4)
                            .push(text(proxy.to_string()))
                            .push(space::horizontal())
                            .push(
                                button(
                                    svg(svg::Handle::from_memory(X_ICON))
                                        .width(Length::Fixed(15_f32))
                                        .height(Length::Fixed(15_f32)),
                                )
                                .style(styles::button::icon)
                                .on_press(Message::RemoveProxy(index))
                                .padding(4),
                            )
                            .push(space::horizontal().width(Length::Fixed(8_f32))),
                    )
                    .style(styles::container::download_style(index))
                    .width(Length::Fill),
                )
            }

            if self.config.proxies.is_empty() {
                proxy_display = proxy_display.push(
                    text("No proxies")
                        .width(Length::Fixed(100_f32))
                        .height(Length::Fixed(35_f32))
                        .align_y(Vertical::Center)
                        .align_x(Horizontal::Center),
                );
            }

            column = column.push(
                container(
                    Column::new()
                        .push(scrollable(proxy_display).height(Length::Fixed(125_f32)))
                        .push(space::vertical())
                        .push(
                            container(
                                button(" Add proxies ")
                                    .on_press(Message::AddProxies)
                                    .style(styles::button::primary)
                                    .padding(4),
                            )
                            .padding(5),
                        ),
                )
                .style(container::bordered_box)
                .height(Length::Fixed(170_f32))
                .padding(2),
            );
        } else if self.config.proxy_mode == ProxyMode::Single {
            column = column.push(
                text_input("Proxy url", &self.proxy_input)
                    .on_input(Message::ProxyUrlChanged)
                    .style(styles::text_input::url_input_style(UrlStatus::None))
                    .padding(6),
            );
        }

        Row::new()
            .push(space::horizontal().width(Length::Fixed(8_f32)))
            .push(column)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Message, Settings};
    use crate::config::{
        Config, GraphColors, GraphHeight, GraphPlacement, GraphStyle, GraphWindow, LayoutPreset,
        LayoutToggle,
    };

    #[test]
    fn download_session_restore_is_disabled_by_default_and_toggleable() {
        let mut settings = Settings::new(Config::default());

        assert!(!settings.config.persist_download_sessions);
        assert!(matches!(
            settings.update(Message::PersistDownloadSessionsChanged(true)),
            Action::None
        ));
        assert!(settings.config.persist_download_sessions);
    }

    #[test]
    fn display_preferences_toggle_without_rebuild() {
        let mut settings = Settings::new(Config::default());

        assert!(matches!(
            settings.update(Message::LayoutToggled(LayoutToggle::ProgressBars, false)),
            Action::None
        ));
        assert!(matches!(
            settings.update(Message::LayoutToggled(LayoutToggle::DownloadSizes, false)),
            Action::None
        ));
        assert!(!settings.config.layout.show_progress_bars);
        assert!(!settings.config.layout.show_download_sizes);
        assert!(!settings.rebuild_available);
    }

    #[test]
    fn graph_options_apply_live_without_rebuilding_the_client() {
        let mut settings = Settings::new(Config::default());

        for message in [
            Message::LayoutToggled(LayoutToggle::Graphs, true),
            Message::GraphStyleChanged(GraphStyle::Bars),
            Message::GraphWindowChanged(GraphWindow::TwoMinutes),
            Message::GraphHeightChanged(GraphHeight::Large),
            Message::GraphPlacementChanged(GraphPlacement::AboveDownloads),
            Message::GraphColorsChanged(GraphColors::Accent),
        ] {
            assert!(matches!(settings.update(message), Action::None));
        }

        let graphs = settings.config.layout.graphs;
        assert!(graphs.enabled);
        assert_eq!(graphs.style, GraphStyle::Bars);
        assert_eq!(graphs.window, GraphWindow::TwoMinutes);
        assert_eq!(graphs.height, GraphHeight::Large);
        assert_eq!(graphs.placement, GraphPlacement::AboveDownloads);
        assert_eq!(graphs.colors, GraphColors::Accent);
        assert!(!settings.rebuild_available);
    }

    #[test]
    fn presets_and_reset_restore_the_classic_layout() {
        let mut settings = Settings::new(Config::default());

        settings.update(Message::LayoutPresetSelected(LayoutPreset::Minimal));
        assert_eq!(
            settings.config.layout.matching_preset(),
            Some(LayoutPreset::Minimal)
        );
        assert!(!settings.config.layout.show_error_log);

        settings.update(Message::LayoutPresetSelected(LayoutPreset::Dashboard));
        assert!(settings.config.layout.graphs.enabled);

        settings.update(Message::ResetConfig);
        assert_eq!(
            settings.config.layout.matching_preset(),
            Some(LayoutPreset::Classic)
        );
        assert!(!settings.config.layout.graphs.enabled);
    }

    #[test]
    fn check_for_updates_returns_check_for_updates_action() {
        let mut settings = Settings::new(Config::default());

        assert!(matches!(
            settings.update(Message::CheckForUpdates),
            Action::CheckForUpdates
        ));
    }
}
