use crate::app::MONOSPACE;
use crate::app::components::{download_item, metric_graph};
use crate::app::metrics::TransferMetrics;
use crate::app::screens::choose_files::QueuedDownload;
use crate::config::{DownloadsLayout, GraphPlacement};
use crate::{Download, app::styles};
use iced::alignment::{Horizontal, Vertical};
use iced::widget::{Column, Row, button, container, scrollable, space, text};
use iced::{Border, Element, Length, Theme};
use std::collections::HashMap;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

pub(crate) struct Home {
    active_downloads: HashMap<String, Download>,
    stopped_downloads: Vec<StoppedDownload>,
    errors: Vec<String>,
    bandwidth_counter: usize,
    metrics: TransferMetrics,
}

/// A download that ended without a usable file and can be retried.
struct StoppedDownload {
    queued: QueuedDownload,
    status: String,
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    CancelDownloads,
    CancelDownload(String),
    PauseDownloads,
    PauseDownload(String),
    ResumeDownloads,
    ResumeDownload(String),
    RetryDownload(String),
    RetryDownloads,
    DismissDownload(String),
    RemoveUnrestored,
}

pub(crate) enum Action {
    None,
    StopWorkers,
    Retry(Vec<QueuedDownload>),
    Dismissed(String),
    RemoveUnrestored,
}

impl Home {
    pub(crate) fn new() -> Self {
        Self {
            active_downloads: HashMap::new(),
            stopped_downloads: Vec::new(),
            errors: Vec::new(),
            bandwidth_counter: 0,
            metrics: TransferMetrics::default(),
        }
    }

    pub(crate) fn add_active_download(&mut self, download: Download) {
        self.metrics.track(&download, Instant::now());
        self.active_downloads
            .insert(download.node.handle.clone(), download);
    }

    pub(crate) fn remove_active_download(&mut self, id: &str) -> Option<Download> {
        let download = self.active_downloads.remove(id)?;
        self.bandwidth_counter += download.downloaded.load(Relaxed);
        self.metrics.finish(&download);
        Some(download)
    }

    pub(crate) fn add_stopped_download(&mut self, queued: QueuedDownload, status: String) {
        self.stopped_downloads
            .push(StoppedDownload { queued, status });
    }

    pub(crate) fn remove_stopped_download(&mut self, id: &str) {
        self.stopped_downloads
            .retain(|stopped| stopped.queued.download.node.handle != id);
    }

    pub(crate) fn add_error(&mut self, error: String) {
        self.errors.push(error);
    }

    pub(crate) fn active_downloads(&self) -> &HashMap<String, Download> {
        &self.active_downloads
    }

    pub(crate) fn has_active_downloads(&self) -> bool {
        !self.active_downloads.is_empty()
    }

    /// Records one point of graph history. Called once per UI refresh tick.
    pub(crate) fn sample_metrics(&mut self, now: Instant) {
        self.metrics.sample(self.active_downloads.values(), now);
    }

    /// Clears graph history once a transfer session ends.
    pub(crate) fn reset_metrics(&mut self) {
        self.metrics.reset();
    }

    pub(crate) fn update(&mut self, message: Message) -> Action {
        match message {
            Message::CancelDownloads => {
                for (_, download) in self.active_downloads.drain() {
                    download.cancel();
                }
                self.metrics.reset();
                Action::StopWorkers
            }
            Message::CancelDownload(id) => {
                if let Some(download) = self.active_downloads.get(&id) {
                    download.cancel();
                }
                Action::None
            }
            Message::PauseDownloads => {
                for download in self.active_downloads.values() {
                    download.pause();
                }
                Action::None
            }
            Message::PauseDownload(id) => {
                if let Some(download) = self.active_downloads.get(&id) {
                    download.pause();
                }
                Action::None
            }
            Message::ResumeDownloads => {
                for download in self.active_downloads.values() {
                    download.resume();
                }
                Action::None
            }
            Message::ResumeDownload(id) => {
                if let Some(download) = self.active_downloads.get(&id) {
                    download.resume();
                }
                Action::None
            }
            // Rows stay until the session accepts their downloads again.
            Message::RetryDownload(id) => Action::Retry(
                self.stopped_downloads
                    .iter()
                    .filter(|stopped| stopped.queued.download.node.handle == id)
                    .map(|stopped| stopped.queued.clone())
                    .collect(),
            ),
            Message::RetryDownloads => Action::Retry(
                self.stopped_downloads
                    .iter()
                    .map(|stopped| stopped.queued.clone())
                    .collect(),
            ),
            Message::DismissDownload(id) => {
                self.remove_stopped_download(&id);
                Action::Dismissed(id)
            }
            Message::RemoveUnrestored => Action::RemoveUnrestored,
        }
    }

    fn bulk_control_message(&self) -> Message {
        if self.active_downloads.values().all(Download::is_paused) {
            Message::ResumeDownloads
        } else {
            Message::PauseDownloads
        }
    }

    /// `notice` explains why downloads are waiting, when they are. `unrestored`
    /// counts saved downloads that could not be brought back.
    pub(crate) fn view(
        &self,
        layout: DownloadsLayout,
        notice: Option<String>,
        unrestored: usize,
        narrow: bool,
    ) -> Element<'_, Message> {
        let mut download_list = Column::new();

        for (index, (_id, download)) in self.active_downloads.iter().enumerate() {
            download_list = download_list.push(
                download_item::download_item(download, index, &layout, narrow).map(
                    |msg| match msg {
                        download_item::Message::Pause(id) => Message::PauseDownload(id),
                        download_item::Message::Resume(id) => Message::ResumeDownload(id),
                        download_item::Message::Cancel(id) => Message::CancelDownload(id),
                    },
                ),
            );
        }

        for (index, stopped) in self.stopped_downloads.iter().enumerate() {
            download_list = download_list.push(
                download_item::stopped_download_item(
                    &stopped.queued.download,
                    &stopped.status,
                    self.active_downloads.len() + index,
                    &layout,
                )
                .map(|msg| match msg {
                    download_item::StoppedMessage::Retry(id) => Message::RetryDownload(id),
                    download_item::StoppedMessage::Dismiss(id) => Message::DismissDownload(id),
                }),
            );
        }

        if self.active_downloads.is_empty() && self.stopped_downloads.is_empty() {
            download_list = download_list.push(
                text("No active downloads")
                    .height(Length::Fixed(30_f32))
                    .width(Length::Fixed(165_f32))
                    .align_y(Vertical::Center)
                    .align_x(Horizontal::Center),
            )
        }

        let mut download_group = Column::new().push(scrollable(download_list).height(Length::Fill));

        if let Some(footer) = self.footer(&layout) {
            download_group = download_group.push(footer);
        }

        let mut panels = Column::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .spacing(5);

        let graphs = (layout.graphs.enabled
            && layout.graphs.shows_any_metric()
            && self.has_active_downloads())
        .then(|| metric_graph::live_graphs(&self.metrics, layout.graphs));
        let (graphs_above, graphs_below) = match layout.graphs.placement {
            GraphPlacement::AboveDownloads => (graphs, None),
            GraphPlacement::BelowDownloads => (None, graphs),
        };

        if let Some(notice) = notice {
            panels = panels.push(
                container(text(notice).style(text::warning))
                    .style(styles::container::download_list_style())
                    .padding(8)
                    .width(Length::Fill),
            );
        }

        if unrestored > 0 {
            let explanation = if unrestored == 1 {
                "1 saved download could not be restored. It is tried again at the next start."
                    .to_string()
            } else {
                format!(
                    "{unrestored} saved downloads could not be restored. They are tried again at the next start."
                )
            };
            panels = panels.push(
                container(
                    Row::new()
                        .spacing(8)
                        .align_y(Vertical::Center)
                        .push(text(explanation).style(text::warning).width(Length::Fill))
                        .push(
                            button(" Remove ")
                                .on_press(Message::RemoveUnrestored)
                                .style(styles::button::warning),
                        ),
                )
                .style(styles::container::download_list_style())
                .padding(8)
                .width(Length::Fill),
            );
        }

        if let Some(graphs) = graphs_above {
            panels = panels.push(graphs);
        }

        panels = panels.push(
            container(download_group)
                .style(styles::container::download_list_style())
                .padding(2)
                .width(Length::Fill)
                .height(Length::FillPortion(2)),
        );

        if let Some(graphs) = graphs_below {
            panels = panels.push(graphs);
        }

        if layout.show_error_log {
            panels = panels.push(
                container(self.error_panel())
                    .style(styles::container::download_list_style())
                    .padding(8)
                    .width(Length::Fill)
                    .height(Length::FillPortion(1)),
            );
        }

        container(panels).into()
    }

    /// The bar under the download list. Returns None when every part of it is
    /// hidden or there is nothing to control.
    fn footer(&self, layout: &DownloadsLayout) -> Option<Element<'_, Message>> {
        if self.active_downloads.is_empty() && self.stopped_downloads.is_empty() {
            return None;
        }

        // Errors stay discoverable when the error log panel is hidden.
        let hidden_errors =
            (!layout.show_error_log && !self.errors.is_empty()).then_some(self.errors.len());
        if !layout.show_bulk_controls && !layout.show_data_used && hidden_errors.is_none() {
            return None;
        }

        let mut footer = Row::new()
            .spacing(10)
            .padding(8)
            .height(Length::Fixed(45_f32));

        if layout.show_bulk_controls && self.has_active_downloads() {
            footer = footer
                .push(
                    if matches!(self.bulk_control_message(), Message::ResumeDownloads) {
                        button(" Resume All ")
                            .on_press(Message::ResumeDownloads)
                            .style(styles::button::primary)
                    } else {
                        button(" Pause All ")
                            .on_press(Message::PauseDownloads)
                            .style(styles::button::primary)
                    },
                )
                .push(
                    button(" Cancel All ")
                        .on_press(Message::CancelDownloads)
                        .style(styles::button::warning),
                );
        }

        if layout.show_bulk_controls && !self.stopped_downloads.is_empty() {
            footer = footer.push(
                button(" Retry All ")
                    .on_press(Message::RetryDownloads)
                    .style(styles::button::primary),
            );
        }

        if layout.show_data_used {
            let bandwidth_gb = self.bandwidth_counter as f64 / 1024f64.powi(3);
            footer = footer.push(footer_badge(
                text(format!(" {bandwidth_gb:.2} GB used ").replace('0', "O")).font(MONOSPACE),
            ));
        }

        if let Some(count) = hidden_errors {
            let label = if count == 1 { "error" } else { "errors" };
            footer = footer.push(space::horizontal()).push(footer_badge(
                text(format!(" {count} {label} ").replace('0', "O"))
                    .font(MONOSPACE)
                    .style(text::danger),
            ));
        }

        Some(footer.into())
    }

    fn error_panel(&self) -> Element<'_, Message> {
        let mut error_log = Column::new().push(scrollable(self.error_log()));

        if self.errors.is_empty() {
            error_log = error_log.push(
                text("No errors")
                    .height(Length::Fixed(30_f32))
                    .width(Length::Fixed(70_f32))
                    .align_y(Vertical::Center)
                    .align_x(Horizontal::Center),
            )
        }

        error_log.into()
    }

    fn error_log(&self) -> Element<'_, Message> {
        let mut column = Column::new().spacing(2).width(Length::Fill);

        for error in &self.errors {
            column = column.push(text(error).style(text::danger));
        }

        column.into()
    }
}

fn footer_badge<'a>(content: text::Text<'a>) -> Element<'a, Message> {
    container(content.align_y(Vertical::Center).height(Length::Fill))
        .style(|theme: &Theme| {
            let palette = theme.extended_palette();
            container::Style {
                background: Some(palette.background.strong.color.into()),
                border: Border::default().rounded(4.0),
                ..Default::default()
            }
        })
        .height(Length::Fill)
        .into()
}

#[cfg(test)]
pub(crate) mod tests;
