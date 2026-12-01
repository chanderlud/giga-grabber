use crate::app::MONOSPACE;
use crate::app::helpers::{icon_button, pad_f32};
use crate::app::screens::{PAUSE_ICON, PLAY_ICON, X_ICON};
use crate::app::styles;
use crate::config::DownloadsLayout;
use crate::{Download, format_size};
use iced::alignment::Vertical;
use iced::widget::text::Wrapping;
use iced::widget::{Row, container, progress_bar, space, text};
use iced::{Alignment, Element, Length};
use std::sync::atomic::Ordering;

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Pause(String),
    Resume(String),
    Cancel(String),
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

pub(crate) fn download_item<'a>(
    download: &'a Download,
    index: usize,
    layout: &DownloadsLayout,
) -> Element<'a, Message> {
    let density = Density::of(layout);
    let mut progress = download.progress();
    if progress < 0.1 && progress > 0_f32 {
        progress = 0.1;
    }

    let id = download.node.handle.clone();

    let mut row = Row::new()
        .height(Length::Fixed(density.row_height))
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .push(space::horizontal().width(Length::Fixed(7_f32)))
        .push(
            // Long names are clipped to their column instead of running under the progress bar.
            container(
                text(&download.node.name)
                    .wrapping(Wrapping::None)
                    .height(Length::Fill)
                    .align_y(Vertical::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true),
        );

    if layout.show_progress_bars {
        row = row
            .push(space::horizontal().width(Length::Fixed(3_f32)))
            .push(
                progress_bar(0_f32..=1_f32, progress)
                    .style(styles::progress_bar::custom_style)
                    .length(Length::Fixed(PROGRESS_COLUMN_WIDTH))
                    .girth(Length::Fixed(density.progress_girth)),
            )
            .push(space::horizontal().width(Length::Fixed(10_f32)));
    }

    if layout.show_download_sizes {
        row = row
            .push(
                text({
                    let downloaded = download.downloaded.load(Ordering::Relaxed) as u64;
                    let total = download.node.size;
                    format!("{}/{}", format_size(downloaded), format_size(total)).replace('0', "O")
                })
                .width(Length::Fixed(SIZE_COLUMN_WIDTH))
                .height(Length::Fill)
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
                    .height(Length::Fill)
                    .align_y(Vertical::Center)
                    .font(MONOSPACE)
                    .size(density.speed_text),
            )
            .push(space::horizontal().width(Length::Fixed(5_f32)));
    }

    if layout.show_download_controls {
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

    row = row.push(space::horizontal().width(Length::Fixed(7_f32)));

    container(row)
        .style(styles::container::download_style(index))
        .into()
}
