use crate::ProxyMode;
use crate::app::MONOSPACE;
use crate::app::components::metric_graph;
use crate::app::helpers::UrlStatus;
use crate::app::host::{Host, Picked};
use crate::app::screens::X_ICON;
use crate::app::styles;
use crate::config::proxies::{parse_proxy, read_proxies};
use crate::config::{
    Config, GraphColors, GraphHeight, GraphPlacement, GraphStyle, GraphWindow, LayoutPreset,
    LayoutToggle, MAX_CONCURRENCY, MAX_MAX_WORKERS, MIN_CONCURRENCY, MIN_MAX_WORKERS,
    prepare_download_dir,
};
use iced::alignment::{Horizontal, Vertical};
use iced::widget::{
    Column, Row, button, checkbox, container, pick_list, scrollable, slider, space, svg, text,
    text_input,
};
use iced::{Alignment, Color, Element, Length, Theme};
use num_traits::cast::ToPrimitive;
use std::borrow::Cow;
use std::io::Read;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::time::Duration;

/// Caps the settings pane so rows don't stretch across very wide windows.
const SETTINGS_MAX_WIDTH: f32 = 640.0;
const ROW_HEIGHT: f32 = 30.0;
const SETTING_SPACING: f32 = 6.0;
const CARD_SPACING: f32 = 8.0;
/// Labels of pick list rows share one column so every pick list in a card
/// starts and ends at the same place; "Time window" is the widest label.
const PICK_LIST_LABEL_WIDTH: f32 = 96.0;
/// Pick lists fill the rest of the row up to this width.
const PICK_LIST_MAX_WIDTH: f32 = 170.0;

/// The tabs of the settings screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Section {
    #[default]
    Network,
    General,
    DownloadsPage,
    Graphs,
}

impl Section {
    const ALL: [Self; 4] = [
        Self::Network,
        Self::General,
        Self::DownloadsPage,
        Self::Graphs,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Network => "Network",
            Self::General => "General",
            Self::DownloadsPage => "Downloads page",
            Self::Graphs => "Graphs",
        }
    }
}

#[derive(Clone)]
pub(crate) struct Settings {
    pub(crate) config: Config,
    pub(crate) rebuild_available: bool,
    proxy_input: String,
    theme_options: Vec<String>,
    section: Section,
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
    ProxyListPicked(Picked<Vec<u8>>),
    ChooseDownloadDir,
    FolderPicked(Picked<PathBuf>),
    ResetDownloadDir,
    RemoveProxy(usize),
    RebuildMega,
    SectionSelected(Section),
    CheckForUpdatesChanged(bool),
    PersistDownloadSessionsChanged(bool),
    ResumeAfterLimitChanged(bool),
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
    SaveConfig,
    RebuildRequired(Config),
    ShowError(String),
    CheckForUpdates,
    ThemeChanged,
    PickFolder,
    PickProxyList,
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
            section: Section::default(),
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

    pub(crate) fn section(&self) -> Section {
        self.section
    }

    pub(crate) fn select_section(&mut self, section: Section) {
        self.section = section;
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
                if let Ok(proxy) = parse_proxy(&self.proxy_input) {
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
                } else {
                    Action::SaveConfig
                }
            }
            Message::ResetConfig => {
                self.config = Config::default();
                self.rebuild_available = true;
                Action::ThemeChanged
            }
            Message::ThemeChanged(theme) => {
                self.config.theme = theme;
                Action::ThemeChanged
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
            Message::AddProxies => Action::PickProxyList,
            Message::ProxyListPicked(picked) => match picked {
                Ok(None) => Action::None,
                Ok(Some(list)) => self.add_proxies_from(list.as_slice()),
                Err(error) => Action::ShowError(error),
            },
            Message::ChooseDownloadDir => Action::PickFolder,
            Message::FolderPicked(picked) => match picked {
                Ok(None) => Action::None,
                Ok(Some(folder)) => self.use_download_dir(folder),
                Err(error) => Action::ShowError(error),
            },
            Message::ResumeAfterLimitChanged(enabled) => {
                self.config.resume_after_limit = enabled;
                Action::None
            }
            Message::ResetDownloadDir => {
                self.config.download_dir = None;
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
            Message::SectionSelected(section) => {
                self.section = section;
                Action::None
            }
        }
    }

    fn use_download_dir(&mut self, folder: PathBuf) -> Action {
        if let Err(error) = prepare_download_dir(&folder) {
            return Action::ShowError(format!(
                "Cannot save files in {}: {error}",
                folder.display()
            ));
        }
        self.config.download_dir = Some(folder);
        Action::None
    }

    /// Adds every usable proxy from a list and names the lines that were skipped.
    fn add_proxies_from(&mut self, list: impl Read) -> Action {
        let (proxies, invalid) = match read_proxies(list) {
            Ok(result) => result,
            Err(error) => {
                return Action::ShowError(format!("Failed to read proxy list: {error}"));
            }
        };
        if !proxies.is_empty() {
            self.config.proxies.extend(proxies);
            self.rebuild_available = true;
        }
        if invalid.is_empty() {
            return Action::None;
        }
        let lines: Vec<String> = invalid.iter().map(|line| line.number.to_string()).collect();
        Action::ShowError(format!(
            "Skipped lines that are not proxies: {}",
            lines.join(", ")
        ))
    }

    /// Leaves out what `host` cannot do. Cards that sit side by side are stacked
    /// when the page is `narrow`.
    pub(crate) fn view(&self, host: &Host, narrow: bool) -> Element<'_, Message> {
        let body = match self.section {
            Section::Network => self.network_section(host, narrow),
            Section::General => self.general_section(host, narrow),
            Section::DownloadsPage => self.downloads_page_section(narrow),
            Section::Graphs => self.graphs_section(narrow),
        };

        container(
            Column::new()
                .width(Length::Fill)
                .height(Length::Fill)
                .spacing(10)
                .push(self.section_tabs(narrow))
                // Every section fits the default window; scrolling is only a
                // fallback for small windows and long proxy lists.
                .push(scrollable(body).width(Length::Fill).height(Length::Fill))
                .push(self.action_bar()),
        )
        .width(Length::Fill)
        .max_width(SETTINGS_MAX_WIDTH)
        .into()
    }

    fn section_tabs(&self, narrow: bool) -> Element<'_, Message> {
        let tabs = Section::ALL
            .into_iter()
            .fold(Row::new().spacing(4), |row, section| {
                let label = match section {
                    Section::DownloadsPage if narrow => "Downloads",
                    _ => section.label(),
                };
                row.push(
                    button(
                        text(label)
                            .size(15)
                            .width(Length::Fill)
                            .align_x(Horizontal::Center),
                    )
                    .width(Length::FillPortion(1))
                    .padding([5, 6])
                    .style(styles::button::segment(self.section == section))
                    .on_press(Message::SectionSelected(section)),
                )
            });

        container(tabs)
            .padding(4)
            .width(Length::Fill)
            .style(styles::container::segmented_style())
            .into()
    }

    fn action_bar(&self) -> Element<'_, Message> {
        let mut apply_button = button(" Apply ").style(styles::button::primary);
        if self.rebuild_available {
            apply_button = apply_button.on_press(Message::RebuildMega);
        }

        let mut bar = Row::new()
            .spacing(10)
            .align_y(Alignment::Center)
            .push(
                button(" Save ")
                    .style(styles::button::primary)
                    .on_press(Message::SaveConfig),
            )
            .push(apply_button)
            .push(
                button(" Reset ")
                    .style(styles::button::warning)
                    .on_press(Message::ResetConfig),
            );

        if self.rebuild_available {
            bar = bar.push(space::horizontal()).push(
                text("Apply to use the new network settings")
                    .size(13)
                    .style(muted_text),
            );
        }

        bar.into()
    }

    fn network_section(&self, host: &Host, narrow: bool) -> Element<'_, Message> {
        let mut transfers = Column::new().spacing(SETTING_SPACING);
        // The system decides how many of its downloads run at once.
        if host.system_downloads_for(&self.config).is_none() {
            transfers = transfers
                .push(self.settings_slider(
                    0,
                    self.config.max_workers,
                    MIN_MAX_WORKERS as f64..=MAX_MAX_WORKERS as f64,
                    "Max workers",
                    self.config.max_workers.to_string(),
                ))
                .push(self.settings_slider(
                    1,
                    self.config.concurrency_budget,
                    MIN_CONCURRENCY as f64..=MAX_CONCURRENCY as f64,
                    "Concurrency budget",
                    self.config.concurrency_budget.to_string(),
                ));
        }
        let transfers = transfers.push(self.settings_slider(
            3,
            self.config.max_retries as usize,
            1_f64..=10_f64,
            "Max retries",
            self.config.max_retries.to_string(),
        ));

        let timing = Column::new()
            .spacing(SETTING_SPACING)
            .push(self.settings_slider(
                2,
                self.config.timeout.as_millis() as usize,
                100_f64..=60000_f64,
                "Timeout",
                format_duration(self.config.timeout),
            ))
            .push(self.settings_slider(
                4,
                self.config.min_retry_delay.as_millis() as usize,
                100_f64..=self.config.max_retry_delay.as_millis() as f64,
                "Min retry delay",
                format_duration(self.config.min_retry_delay),
            ))
            .push(self.settings_slider(
                5,
                self.config.max_retry_delay.as_millis() as usize,
                self.config.min_retry_delay.as_millis() as f64..=60000_f64,
                "Max retry delay",
                format_duration(self.config.max_retry_delay),
            ));

        let proxy = Column::new()
            .spacing(SETTING_SPACING)
            .push(self.settings_picklist(
                "Mode",
                proxy_modes(host),
                Some(self.config.proxy_mode),
                Message::ProxyModeChanged,
            ))
            .push(self.proxy_selector());

        Column::new()
            .spacing(CARD_SPACING)
            .push(card_pair(
                narrow,
                card("Transfers", transfers),
                card("Timeouts and retries", timing),
            ))
            .push(card("Proxy", proxy))
            .into()
    }

    fn general_section(&self, host: &Host, narrow: bool) -> Element<'_, Message> {
        let appearance = Column::new().spacing(SETTING_SPACING).push(
            Row::new()
                .height(Length::Fixed(ROW_HEIGHT))
                .align_y(Alignment::Center)
                .push(text("Theme"))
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

        let startup = Column::new()
            .spacing(SETTING_SPACING)
            .push(self.settings_checkbox(
                "Restore downloads",
                self.config.persist_download_sessions,
                Message::PersistDownloadSessionsChanged,
            ))
            .push(self.settings_checkbox(
                "Check for updates",
                self.config.check_for_updates,
                Message::CheckForUpdatesChanged,
            ))
            .push(
                Row::new().push(space::horizontal()).push(
                    button(text("Check now").align_x(Horizontal::Center))
                        .width(Length::Fixed(120_f32))
                        .style(styles::button::primary)
                        .on_press(Message::CheckForUpdates),
                ),
            );

        let folder = self.config.download_dir();
        let mut downloads = Column::new().spacing(SETTING_SPACING).push(
            text(folder.display().to_string())
                .size(13)
                .wrapping(text::Wrapping::WordOrGlyph)
                .width(Length::Fill),
        );
        if host.pick_folder.is_some() {
            downloads = downloads.push(
                Row::new()
                    .spacing(8)
                    .push(
                        button(text("Choose folder").align_x(Horizontal::Center))
                            .width(Length::Fixed(120_f32))
                            .style(styles::button::primary)
                            .on_press(Message::ChooseDownloadDir),
                    )
                    .push(
                        button(text("Use default").align_x(Horizontal::Center))
                            .width(Length::Fixed(120_f32))
                            .style(styles::button::warning)
                            .on_press_maybe(
                                self.config
                                    .download_dir
                                    .is_some()
                                    .then_some(Message::ResetDownloadDir),
                            ),
                    ),
            );
        }

        Column::new()
            .spacing(CARD_SPACING)
            .push(card_pair(
                narrow,
                card("Appearance", appearance),
                card("On startup", startup),
            ))
            .push(card("Download folder for new downloads", downloads))
            .push(card(
                "Bandwidth limit",
                self.settings_checkbox(
                    "Resume automatically when MEGA's limit ends",
                    self.config.resume_after_limit,
                    Message::ResumeAfterLimitChanged,
                ),
            ))
            .into()
    }

    fn downloads_page_section(&self, narrow: bool) -> Element<'_, Message> {
        let active_preset = self.config.layout.matching_preset();
        let presets = LayoutPreset::ALL.into_iter().fold(
            Row::new().spacing(6).width(Length::Fill),
            |row, preset| {
                let selected = active_preset == Some(preset);
                row.push(
                    button(
                        Column::new()
                            .spacing(1)
                            .width(Length::Fill)
                            .push(text(preset.to_string()).size(15))
                            .push(
                                text(preset.description())
                                    .size(11)
                                    .style(move |theme| preset_description_style(theme, selected)),
                            ),
                    )
                    .width(Length::FillPortion(1))
                    .padding([6, 10])
                    .style(styles::button::chip(selected))
                    .on_press(Message::LayoutPresetSelected(preset)),
                )
            },
        );

        let rows = self.layout_checkboxes(&[
            ("Progress bars", LayoutToggle::ProgressBars),
            ("Download sizes", LayoutToggle::DownloadSizes),
            ("Transfer speeds", LayoutToggle::DownloadSpeeds),
            ("Pause and cancel buttons", LayoutToggle::DownloadControls),
            ("Compact rows", LayoutToggle::CompactDownloads),
        ]);
        let page = self.layout_checkboxes(&[
            ("Pause All and Cancel All", LayoutToggle::BulkControls),
            ("Data used counter", LayoutToggle::DataUsed),
            ("Error log", LayoutToggle::ErrorLog),
        ]);

        Column::new()
            .spacing(CARD_SPACING)
            .push(card("Preset", presets))
            .push(card_pair(
                narrow,
                card("Download rows", rows),
                card("Page", page),
            ))
            .into()
    }

    fn graphs_section(&self, narrow: bool) -> Element<'_, Message> {
        let graphs = self.config.layout.graphs;

        let shown = self.layout_checkboxes(&[
            ("Show live graphs", LayoutToggle::Graphs),
            ("Throughput", LayoutToggle::ThroughputGraph),
            ("Requests per second", LayoutToggle::RequestsGraph),
            ("Active downloads", LayoutToggle::ActiveDownloadsGraph),
        ]);
        let drawing = self.layout_checkboxes(&[
            ("Grid lines", LayoutToggle::GraphGrid),
            ("Smooth lines", LayoutToggle::SmoothGraphs),
        ]);
        let appearance = Column::new()
            .spacing(SETTING_SPACING)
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
            ));

        let mut column = Column::new().spacing(CARD_SPACING).push(card_pair(
            narrow,
            Column::new()
                .spacing(CARD_SPACING)
                .width(Length::FillPortion(1))
                .push(card("Graphs", shown))
                .push(card("Drawing", drawing))
                .into(),
            card("Appearance", appearance),
        ));

        if graphs.shows_any_metric() {
            column = column.push(
                Column::new()
                    .spacing(4)
                    .push(text("Preview").size(13).style(muted_text))
                    .push(metric_graph::preview_graphs(graphs)),
            );
        }

        column.into()
    }

    fn layout_checkboxes<'a>(&self, toggles: &[(&'a str, LayoutToggle)]) -> Column<'a, Message> {
        toggles.iter().fold(
            Column::new().spacing(SETTING_SPACING),
            |column, (label, toggle)| column.push(self.layout_checkbox(label, *toggle)),
        )
    }

    fn layout_checkbox<'a>(&self, label: &'a str, toggle: LayoutToggle) -> Element<'a, Message> {
        self.settings_checkbox(
            label,
            self.config.layout.is_enabled(toggle),
            move |enabled| Message::LayoutToggled(toggle, enabled),
        )
    }

    /// A slider with its label and current value on the line above it, so
    /// two slider cards fit side by side.
    fn settings_slider<'a>(
        &self,
        index: usize,
        value: usize,
        range: RangeInclusive<f64>,
        label: &'a str,
        display: String,
    ) -> Element<'a, Message> {
        Column::new()
            .spacing(2)
            .push(
                Row::new()
                    .align_y(Alignment::Center)
                    .push(text(label))
                    .push(space::horizontal())
                    .push(text(display.replace('0', "O")).font(MONOSPACE).size(16)),
            )
            .push(
                slider(range, value as f64, move |value| {
                    Message::SettingsSlider((index, value))
                })
                .width(Length::Fill)
                .height(22)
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
            .height(Length::Fixed(ROW_HEIGHT))
            .align_y(Alignment::Center)
            .push(text(label).width(Length::Fixed(PICK_LIST_LABEL_WIDTH)))
            .push(
                container(
                    container(
                        pick_list(options, selected, message)
                            .width(Length::Fill)
                            .style(styles::pick_list::default),
                    )
                    .width(Length::Fill)
                    .max_width(PICK_LIST_MAX_WIDTH),
                )
                .width(Length::Fill)
                .align_x(Horizontal::Right),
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
            .height(Length::Fixed(ROW_HEIGHT))
            .align_y(Alignment::Center)
            .push(text(label))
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
                        .push(scrollable(proxy_display).height(Length::Fixed(100_f32)))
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
                .height(Length::Fixed(145_f32))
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

        column.into()
    }
}

/// Two groups of settings side by side, or stacked when the page is `narrow`.
fn card_pair<'a>(
    narrow: bool,
    first: Element<'a, Message>,
    second: Element<'a, Message>,
) -> Element<'a, Message> {
    if narrow {
        Column::new()
            .spacing(CARD_SPACING)
            .push(first)
            .push(second)
            .into()
    } else {
        Row::new()
            .spacing(CARD_SPACING)
            .push(first)
            .push(second)
            .into()
    }
}

/// A titled group of related settings.
fn card<'a>(title: &'a str, body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(
        Column::new()
            .spacing(6)
            .push(text(title).size(14).style(|theme: &Theme| text::Style {
                color: Some(theme.extended_palette().primary.strong.color),
            }))
            .push(body),
    )
    .style(styles::container::download_list_style())
    .padding([8, 12])
    .width(Length::FillPortion(1))
    .into()
}

/// A proxy list can only be filled from a file.
fn proxy_modes(host: &Host) -> &'static [ProxyMode] {
    if host.pick_text_file.is_some() {
        &ProxyMode::ALL
    } else {
        &[ProxyMode::None, ProxyMode::Single]
    }
}

fn muted_text(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(
            theme
                .extended_palette()
                .background
                .base
                .text
                .scale_alpha(0.65),
        ),
    }
}

fn preset_description_style(theme: &Theme, selected: bool) -> text::Style {
    let palette = theme.extended_palette();
    let color: Color = if selected {
        palette.primary.strong.text
    } else {
        palette.background.base.text
    };
    text::Style {
        color: Some(color.scale_alpha(0.75)),
    }
}

fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1_000 {
        format!("{millis} ms")
    } else {
        format!("{:.1} s", duration.as_secs_f32())
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Message, Section, Settings, format_duration};
    use crate::config::{
        Config, GraphColors, GraphHeight, GraphPlacement, GraphStyle, GraphWindow, LayoutPreset,
        LayoutToggle,
    };
    use std::time::Duration;

    #[test]
    fn switching_tabs_changes_no_settings() {
        let mut settings = Settings::new(Config::default());
        assert_eq!(settings.section(), Section::Network);

        for section in Section::ALL {
            assert!(matches!(
                settings.update(Message::SectionSelected(section)),
                Action::None
            ));
            assert_eq!(settings.section(), section);
        }

        assert!(!settings.rebuild_available);
        assert_eq!(settings.config.layout, Config::default().layout);
    }

    #[test]
    fn importing_proxies_keeps_the_usable_ones_and_names_the_rest() {
        let mut settings = Settings::new(Config::default());

        let list = "1.2.3.4:1000\nnot a proxy\nsocks5://5.6.7.8:2000\nftp://9.9.9.9\n";
        let Action::ShowError(error) = settings.add_proxies_from(list.as_bytes()) else {
            panic!("skipped lines must be reported");
        };
        assert_eq!(error, "Skipped lines that are not proxies: 2, 4");
        assert_eq!(settings.config.proxies.len(), 2);
        assert!(settings.rebuild_available);

        // A UTF-16 file from a Windows editor used to crash the app.
        let utf16 = [0xff, 0xfe, b'1', 0, b'.', 0];
        assert!(matches!(
            settings.add_proxies_from(&utf16[..]),
            Action::ShowError(_)
        ));
        assert_eq!(settings.config.proxies.len(), 2);
    }

    #[test]
    fn a_download_folder_is_checked_before_it_is_used() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let folder = temp.path().join("Music");
        let blocked = temp.path().join("file.txt");
        std::fs::write(&blocked, b"not a folder").expect("write file");
        let mut settings = Settings::new(Config::default());

        assert!(matches!(
            settings.use_download_dir(folder.clone()),
            Action::None
        ));
        assert_eq!(settings.config.download_dir(), folder);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);

        // A folder that cannot be used leaves the current one in place.
        let Action::ShowError(error) = settings.use_download_dir(blocked) else {
            panic!("an unusable folder must be reported");
        };
        assert!(error.contains("file.txt"), "{error}");
        assert_eq!(settings.config.download_dir(), folder);

        settings.update(Message::ResetDownloadDir);
        assert_eq!(
            settings.config.download_dir(),
            Config::default().download_dir()
        );
        assert!(!settings.rebuild_available);
    }

    #[test]
    fn durations_are_shown_in_readable_units() {
        assert_eq!(format_duration(Duration::from_millis(100)), "100 ms");
        assert_eq!(format_duration(Duration::from_millis(999)), "999 ms");
        assert_eq!(format_duration(Duration::from_secs(20)), "20.0 s");
        assert_eq!(format_duration(Duration::from_millis(12_345)), "12.3 s");
    }

    #[test]
    fn download_session_restore_is_on_by_default_and_toggleable() {
        let mut settings = Settings::new(Config::default());

        assert!(settings.config.persist_download_sessions);
        assert!(matches!(
            settings.update(Message::PersistDownloadSessionsChanged(false)),
            Action::None
        ));
        assert!(!settings.config.persist_download_sessions);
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
