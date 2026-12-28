use crate::Download;
use crate::app::MONOSPACE;
use crate::app::components::ellipsized_text::EllipsizedText;
use crate::app::helpers::{icon_button, pad_f32};
use crate::app::screens::{PAUSE_ICON, PLAY_ICON, X_ICON};
use crate::app::styles;
use crate::config::DownloadsLayout;
use iced::alignment::Vertical;
use iced::widget::text::Wrapping;
use iced::widget::{Column, Row, button, container, progress_bar, space, text};
use iced::{Alignment, Element, Length, Theme};
use std::sync::atomic::Ordering;

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Pause(String),
    Resume(String),
    Cancel(String),
}

#[derive(Debug, Clone)]
pub(crate) enum StoppedMessage {
    Retry(String),
    Dismiss(String),
}

const PROGRESS_COLUMN_WIDTH: f32 = 80.0;
const SIZE_COLUMN_WIDTH: f32 = 105.0;
const SPEED_COLUMN_WIDTH: f32 = 90.0;

/// Row geometry for the regular and compact download list densities.
struct Density {
    row_height: f32,
    icon_size: f32,
    progress_girth: f32,
    size_text: u32,
    speed_text: u32,
}

impl Density {
    fn of(layout: &DownloadsLayout) -> Self {
        if layout.compact_downloads {
            Self {
                row_height: 26.0,
                icon_size: 17.0,
                progress_girth: 10.0,
                size_text: 12,
                speed_text: 14,
            }
        } else {
            Self {
                row_height: 35.0,
                icon_size: 25.0,
                progress_girth: 15.0,
                size_text: 13,
                speed_text: 16,
            }
        }
    }
}

/// One row with a column for each detail. When `narrow`, the details move to a
/// second line under the name.
pub(crate) fn download_item<'a>(
    download: &'a Download,
    index: usize,
    layout: &DownloadsLayout,
    narrow: bool,
) -> Element<'a, Message> {
    let density = Density::of(layout);
    // Long names end in an ellipsis instead of running under the progress bar.
    let name = EllipsizedText::new(&download.node.name)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Vertical::Center);

    let first_line = Row::new()
        .height(Length::Fixed(density.row_height))
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .push(space::horizontal().width(Length::Fixed(7_f32)))
        .push(name);

    let row: Element<'a, Message> = if narrow {
        let details = Row::new()
            .width(Length::Fill)
            .align_y(Alignment::Center)
            .push(space::horizontal().width(Length::Fixed(7_f32)));
        Column::new()
            .push(push_controls(first_line, download, layout, &density))
            .push(push_details(
                details,
                download,
                layout,
                &density,
                Length::Fill,
            ))
            .into()
    } else {
        let row = push_details(
            first_line,
            download,
            layout,
            &density,
            Length::Fixed(PROGRESS_COLUMN_WIDTH),
        );
        push_controls(row, download, layout, &density).into()
    };

    container(row)
        .style(styles::container::download_style(index))
        .into()
}

/// Adds the progress, size and speed that the layout shows.
fn push_details<'a>(
    mut row: Row<'a, Message>,
    download: &Download,
    layout: &DownloadsLayout,
    density: &Density,
    progress_width: Length,
) -> Row<'a, Message> {
    if layout.show_progress_bars {
        let mut progress = download.progress();
        if progress < 0.1 && progress > 0_f32 {
            progress = 0.1;
        }

        row = row
            .push(space::horizontal().width(Length::Fixed(3_f32)))
            .push(
                progress_bar(0_f32..=1_f32, progress)
                    .style(styles::progress_bar::custom_style)
                    .length(progress_width)
                    .girth(Length::Fixed(density.progress_girth)),
            )
            .push(space::horizontal().width(Length::Fixed(10_f32)));
    }

    if layout.show_download_sizes {
        row = row
            .push(
                text(
                    size_label(
                        download.downloaded.load(Ordering::Relaxed) as u64,
                        download.node.size,
                    )
                    .replace('0', "O"),
                )
                .wrapping(Wrapping::None)
                .width(Length::Fixed(SIZE_COLUMN_WIDTH))
                .height(Length::Fixed(density.row_height))
                .align_y(Vertical::Center)
                .font(MONOSPACE)
                .size(density.size_text),
            )
            .push(space::horizontal().width(Length::Fixed(6_f32)));
    }

    if layout.show_download_speeds {
        row = row
            .push(
                text(format!("{} MB/s", pad_f32(download.speed())).replace('0', "O"))
                    .width(Length::Fixed(SPEED_COLUMN_WIDTH))
                    .height(Length::Fixed(density.row_height))
                    .align_y(Vertical::Center)
                    .font(MONOSPACE)
                    .size(density.speed_text),
            )
            .push(space::horizontal().width(Length::Fixed(5_f32)));
    }

    row
}

/// Adds the cancel and pause buttons when the layout shows them.
fn push_controls<'a>(
    mut row: Row<'a, Message>,
    download: &Download,
    layout: &DownloadsLayout,
    density: &Density,
) -> Row<'a, Message> {
    if layout.show_download_controls {
        let id = download.node.handle.clone();
        let (icon, message) = if download.is_paused() {
            (PLAY_ICON, Message::Resume(id.clone()))
        } else {
            (PAUSE_ICON, Message::Pause(id.clone()))
        };

        row = row
            .push(icon_button(
                X_ICON,
                Message::Cancel(id),
                styles::svg::primary_svg,
                density.icon_size,
            ))
            .push(icon_button(
                icon,
                message,
                styles::svg::primary_svg,
                density.icon_size,
            ));
    }

    row.push(space::horizontal().width(Length::Fixed(7_f32)))
}

/// A download that ended without a usable file. The status and its actions are
/// always visible, whichever parts of the regular rows the layout hides.
pub(crate) fn stopped_download_item<'a>(
    download: &'a Download,
    status: &'a str,
    index: usize,
    layout: &DownloadsLayout,
) -> Element<'a, StoppedMessage> {
    let density = Density::of(layout);
    let id = download.node.handle.clone();

    let status = container(
        EllipsizedText::new(status)
            .width(Length::Fill)
            .size(density.size_text),
    )
    .style(|theme: &Theme| container::Style {
        text_color: Some(theme.palette().danger),
        ..Default::default()
    });

    let row = Row::new()
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .padding([4, 7])
        .spacing(8)
        .push(
            Column::new()
                .width(Length::Fill)
                .push(EllipsizedText::new(&download.node.name).width(Length::Fill))
                .push(status),
        )
        .push(
            button(text("Retry").size(density.speed_text))
                .padding([3, 10])
                .style(styles::button::primary)
                .on_press(StoppedMessage::Retry(id.clone())),
        )
        .push(icon_button(
            X_ICON,
            StoppedMessage::Dismiss(id),
            styles::svg::primary_svg,
            density.icon_size,
        ));

    container(row)
        .style(styles::container::download_style(index))
        .into()
}

/// Formats transfer progress such as "29.3/55.3 MB" or "868 KB/21.1 MB".
///
/// Values keep three significant digits and a shared unit is written once,
/// so the longest label ("1023 KB/1023 MB", 15 characters) fits the size
/// column on one line at both row densities.
fn size_label(downloaded: u64, total: u64) -> String {
    let (downloaded_value, downloaded_unit) = scaled(downloaded);
    let (total_value, total_unit) = scaled(total);

    if downloaded_unit == total_unit {
        format!("{downloaded_value}/{total_value} {total_unit}")
    } else {
        format!("{downloaded_value} {downloaded_unit}/{total_value} {total_unit}")
    }
}

fn scaled(bytes: u64) -> (String, &'static str) {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    let formatted = if unit == 0 || value >= 100.0 {
        format!("{value:.0}")
    } else if value >= 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    };
    (formatted, UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::size_label;

    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    #[test]
    fn shared_units_are_written_once() {
        // The case from the bug report: 29.30 MB of 55.30 MB used to wrap.
        assert_eq!(size_label(30_723_277, 57_985_843), "29.3/55.3 MB");
        assert_eq!(size_label(0, 0), "0/0 B");
        assert_eq!(size_label(3 * GB / 2, 4 * GB), "1.50/4.00 GB");
    }

    #[test]
    fn mixed_units_label_both_values() {
        assert_eq!(size_label(888_832, 22_120_000), "868 KB/21.1 MB");
        assert_eq!(size_label(512, 1_536), "512 B/1.50 KB");
        assert_eq!(size_label(0, 750 * MB), "0 B/750 MB");
    }

    #[test]
    fn every_label_fits_the_size_column_on_one_line() {
        // 105 px at Inconsolata 13 px (half an em per glyph) holds 16 characters.
        let largest_before_each_unit = [KB - 1, MB - 1, GB - 1, 1024 * GB - 1];
        for downloaded in largest_before_each_unit {
            for total in largest_before_each_unit
                .into_iter()
                .filter(|total| *total >= downloaded)
            {
                let label = size_label(downloaded, total);
                assert!(label.chars().count() <= 16, "{label:?} is too long");
            }
        }
        assert_eq!(size_label(MB - 1, GB - 1), "1024 KB/1024 MB");
    }
}
