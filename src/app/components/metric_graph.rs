use crate::app::MONOSPACE;
use crate::app::metrics::{Metric, TransferMetrics};
use crate::app::styles;
use crate::config::{GraphColors, GraphSettings, GraphStyle};
use iced::alignment::{Horizontal, Vertical};
use iced::widget::canvas::{
    self, Frame, LineCap, LineDash, LineJoin, Path, Stroke, gradient, path,
};
use iced::widget::{Column, Row, container, space, text};
use iced::{
    Alignment, Color, Element, Length, Pixels, Point, Rectangle, Renderer, Size, Theme, mouse,
};

/// Space above the plot for the scale and window labels.
const LABEL_BAND: f32 = 12.0;
const LABEL_SIZE: f32 = 10.0;
const TOOLTIP_SIZE: f32 = 11.0;
/// Radius of the halo around the newest point.
const NEWEST_HALO: f32 = 5.0;
/// Radius of the hover marker's ring; its 2 px stroke reaches HOVER_RING + 1.
const HOVER_RING: f32 = 4.0;
/// Room kept between the plot and the canvas's right and bottom edges so the
/// newest-point halo and the hover marker are never clipped, even at a value
/// of zero or on the newest bar.
const MARKER_MARGIN: f32 = NEWEST_HALO + 1.0;
/// Inconsolata advances half an em per glyph.
const MONO_ADVANCE: f32 = 0.5;

impl Metric {
    fn label(self) -> &'static str {
        match self {
            Self::Throughput => "Throughput",
            Self::Requests => "Requests",
            Self::ActiveDownloads => "Active",
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::Throughput => "MB/s",
            Self::Requests => "req/s",
            Self::ActiveDownloads => "running",
        }
    }

    /// Short unit for the scale label inside the plot.
    fn scale_unit(self) -> &'static str {
        match self {
            Self::Throughput => " MB/s",
            Self::Requests => " req/s",
            Self::ActiveDownloads => "",
        }
    }

    fn format(self, value: f32) -> String {
        let value = value.max(0.0);
        let formatted = match self {
            Self::Throughput if value < 10.0 => format!("{value:.2}"),
            Self::Throughput if value < 100.0 => format!("{value:.1}"),
            Self::Requests if value < 10.0 => format!("{value:.1}"),
            _ => format!("{value:.0}"),
        };
        // Match the rest of the app, which avoids Inconsolata's slashed zero.
        formatted.replace('0', "O")
    }

    /// Formats a scale maximum produced by nice_ceiling.
    fn format_scale(self, scale: f32) -> String {
        let formatted = if (scale - scale.round()).abs() < 0.001 {
            format!("{scale:.0}{}", self.scale_unit())
        } else {
            format!("{scale:.1}{}", self.scale_unit())
        };
        formatted.replace('0', "O")
    }

    fn is_integral(self) -> bool {
        matches!(self, Self::ActiveDownloads)
    }

    fn color(self, theme: &Theme, colors: GraphColors) -> Color {
        let palette = theme.extended_palette();
        match (colors, self) {
            (GraphColors::Accent, _) | (GraphColors::Multicolor, Self::Throughput) => {
                palette.primary.strong.color
            }
            (GraphColors::Multicolor, Self::Requests) => palette.warning.base.color,
            (GraphColors::Multicolor, Self::ActiveDownloads) => palette.success.base.color,
        }
    }
}

fn enabled_metrics(settings: &GraphSettings) -> Vec<Metric> {
    [
        (settings.show_throughput, Metric::Throughput),
        (settings.show_requests, Metric::Requests),
        (settings.show_active_downloads, Metric::ActiveDownloads),
    ]
    .into_iter()
    .filter_map(|(enabled, metric)| enabled.then_some(metric))
    .collect()
}

/// The row of live graph cards for the downloads page.
pub(crate) fn live_graphs<'a, Message: 'a>(
    metrics: &TransferMetrics,
    settings: GraphSettings,
) -> Element<'a, Message> {
    enabled_metrics(&settings)
        .into_iter()
        .fold(Row::new().spacing(5).width(Length::Fill), |row, metric| {
            row.push(graph_card(
                metric,
                metrics.series(metric, settings.window.seconds()),
                settings,
            ))
        })
        .into()
}

/// The same graph cards filled with a steady synthetic signal so the settings
/// page can show what the current graph options look like.
pub(crate) fn preview_graphs<'a, Message: 'a>(settings: GraphSettings) -> Element<'a, Message> {
    enabled_metrics(&settings)
        .into_iter()
        .fold(Row::new().spacing(5).width(Length::Fill), |row, metric| {
            row.push(graph_card(
                metric,
                preview_series(metric, settings.window.seconds()),
                settings,
            ))
        })
        .into()
}

fn graph_card<'a, Message: 'a>(
    metric: Metric,
    samples: Vec<f32>,
    settings: GraphSettings,
) -> Element<'a, Message> {
    let colors = settings.colors;
    let current = samples.last().copied().unwrap_or_default();

    let marker = container(space::horizontal().width(Length::Fixed(8.0)))
        .width(Length::Fixed(8.0))
        .height(Length::Fixed(8.0))
        .style(move |theme: &Theme| container::Style {
            background: Some(metric.color(theme, colors).into()),
            border: iced::Border::default().rounded(4.0),
            ..Default::default()
        });

    let header =
        Row::new()
            .spacing(5)
            .align_y(Alignment::Center)
            .push(marker)
            .push(text(metric.label()).size(13).style(muted_text))
            .push(space::horizontal())
            .push(text(metric.format(current)).font(MONOSPACE).size(14).style(
                move |theme: &Theme| text::Style {
                    color: Some(metric.color(theme, colors)),
                },
            ))
            .push(text(metric.unit()).size(10).style(muted_text));

    let graph = canvas::Canvas::new(Sparkline {
        metric,
        samples,
        settings,
    })
    .width(Length::Fill)
    .height(Length::Fixed(settings.height.pixels() + LABEL_BAND));

    container(Column::new().spacing(2).push(header).push(graph))
        .style(styles::container::download_list_style())
        .padding([6, 8])
        .width(Length::FillPortion(1))
        .into()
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

fn preview_series(metric: Metric, count: usize) -> Vec<f32> {
    (0..count)
        .map(|index| {
            let t = index as f32;
            match metric {
                Metric::Throughput => {
                    (7.5 + 3.0 * (t / 7.0).sin() + 1.6 * (t / 2.3).sin() + 0.7 * (t / 1.1).cos())
                        .max(0.0)
                }
                Metric::Requests => (2.0 + 1.4 * (t / 5.0).sin() + (t / 1.7).cos())
                    .max(0.0)
                    .round(),
                Metric::ActiveDownloads => (6.0 + 3.0 * (t / 13.0).sin()).round().clamp(1.0, 10.0),
            }
        })
        .collect()
}

/// Rounds a scale maximum up to a readable step (1, 1.2, 1.5, 2, 2.5, 3, 4,
/// 5, 6, or 8 times a power of ten) so the peak fills most of the plot.
fn nice_ceiling(value: f32) -> f32 {
    const STEPS: [f32; 10] = [1.2, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0];

    if value <= 0.0 || !value.is_finite() {
        return 1.0;
    }
    let magnitude = 10_f32.powf(value.log10().floor());
    let fraction = value / magnitude;
    let nice = if fraction <= 1.0 + f32::EPSILON {
        1.0
    } else {
        STEPS
            .into_iter()
            .find(|step| fraction <= *step + f32::EPSILON)
            .unwrap_or(10.0)
    };
    // Strip float noise such as 1.2 * 10 = 12.000001.
    (nice * magnitude * 1_000.0).round() / 1_000.0
}

struct Sparkline {
    metric: Metric,
    samples: Vec<f32>,
    settings: GraphSettings,
}

/// Plot-area geometry shared by drawing and hover hit testing.
struct Plot {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    scale: f32,
    capacity: usize,
    bars: bool,
}

impl Plot {
    fn new(size: Size, sparkline: &Sparkline) -> Self {
        let peak = sparkline.samples.iter().copied().fold(0.0_f32, f32::max);
        let mut scale = nice_ceiling((peak * 1.05).max(1.0));
        if sparkline.metric.is_integral() {
            scale = scale.ceil();
        }
        Self {
            left: 1.0,
            right: (size.width - MARKER_MARGIN).max(2.0),
            top: LABEL_BAND,
            bottom: (size.height - MARKER_MARGIN).max(LABEL_BAND + 1.0),
            scale,
            capacity: sparkline.settings.window.seconds().max(2),
            bars: sparkline.settings.style == GraphStyle::Bars,
        }
    }

    fn width(&self) -> f32 {
        self.right - self.left
    }

    fn height(&self) -> f32 {
        self.bottom - self.top
    }

    /// Horizontal distance between adjacent samples.
    fn step(&self) -> f32 {
        if self.bars {
            self.width() / self.capacity as f32
        } else {
            self.width() / (self.capacity - 1) as f32
        }
    }

    /// Center x of sample index out of count samples, newest at the right edge.
    fn x(&self, index: usize, count: usize) -> f32 {
        let from_newest = (count - 1 - index) as f32;
        if self.bars {
            self.right - (from_newest + 0.5) * self.step()
        } else {
            self.right - from_newest * self.step()
        }
    }

    fn y(&self, value: f32) -> f32 {
        self.bottom - (value / self.scale).clamp(0.0, 1.0) * self.height()
    }

    fn index_at(&self, x: f32, count: usize) -> Option<usize> {
        if count == 0 || x < self.left || x > self.right {
            return None;
        }
        let from_newest = if self.bars {
            ((self.right - x) / self.step() - 0.5).round()
        } else {
            ((self.right - x) / self.step()).round()
        };
        let from_newest = from_newest.max(0.0) as usize;
        (from_newest < count).then(|| count - 1 - from_newest)
    }
}

impl<Message> canvas::Program<Message> for Sparkline {
    /// The last hovered x position, kept so the graph only redraws when it changes.
    type State = Option<f32>;

    fn update(
        &self,
        state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let canvas::Event::Mouse(_) = event else {
            return None;
        };
        let hovered = cursor.position_in(bounds).map(|position| position.x);
        if hovered != *state {
            *state = hovered;
            return Some(canvas::Action::request_redraw());
        }
        None
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let plot = Plot::new(bounds.size(), self);
        let palette = theme.extended_palette();
        let ink = palette.background.base.text;
        let color = self.metric.color(theme, self.settings.colors);

        self.draw_axes(&mut frame, &plot, ink);

        if self.samples.is_empty() {
            frame.fill_text(canvas::Text {
                content: "Collecting samples…".to_string(),
                position: Point::new(bounds.width / 2.0, plot.top + plot.height() / 2.0),
                color: ink.scale_alpha(0.4),
                size: Pixels(LABEL_SIZE + 1.0),
                align_x: Horizontal::Center.into(),
                align_y: Vertical::Center,
                ..canvas::Text::default()
            });
            return vec![frame.into_geometry()];
        }

        let points: Vec<Point> = self
            .samples
            .iter()
            .enumerate()
            .map(|(index, value)| Point::new(plot.x(index, self.samples.len()), plot.y(*value)))
            .collect();

        match self.settings.style {
            GraphStyle::Bars => self.draw_bars(&mut frame, &plot, &points, color),
            GraphStyle::Area | GraphStyle::Line => {
                if self.settings.style == GraphStyle::Area {
                    let area = Path::new(|builder| {
                        trace(builder, &points, self.settings.smooth, &plot);
                        builder.line_to(Point::new(points[points.len() - 1].x, plot.bottom));
                        builder.line_to(Point::new(points[0].x, plot.bottom));
                        builder.close();
                    });
                    frame.fill(&area, vertical_gradient(&plot, &points, color, 0.45, 0.03));
                }

                if points.len() > 1 {
                    let line = Path::new(|builder| {
                        trace(builder, &points, self.settings.smooth, &plot);
                    });
                    frame.stroke(
                        &line,
                        Stroke::default()
                            .with_color(color)
                            .with_width(1.75)
                            .with_line_cap(LineCap::Round)
                            .with_line_join(LineJoin::Round),
                    );
                }

                let newest = points[points.len() - 1];
                frame.fill(&Path::circle(newest, NEWEST_HALO), color.scale_alpha(0.25));
                frame.fill(&Path::circle(newest, 2.5), color);
            }
        }

        if let Some(position) = cursor.position_in(bounds)
            && let Some(index) = plot.index_at(position.x, points.len())
        {
            self.draw_hover(&mut frame, &plot, points[index], index, color, theme);
        }

        vec![frame.into_geometry()]
    }
}

impl Sparkline {
    fn draw_axes(&self, frame: &mut Frame, plot: &Plot, ink: Color) {
        if self.settings.show_grid {
            for fraction in [0.25, 0.5, 0.75, 1.0] {
                let y = plot.bottom - plot.height() * fraction;
                frame.stroke(
                    &Path::line(Point::new(plot.left, y), Point::new(plot.right, y)),
                    Stroke {
                        line_dash: LineDash {
                            segments: &[2.0, 4.0],
                            offset: 0,
                        },
                        ..Stroke::default()
                            .with_color(ink.scale_alpha(0.12))
                            .with_width(1.0)
                    },
                );
            }
        }

        frame.stroke(
            &Path::line(
                Point::new(plot.left, plot.bottom),
                Point::new(plot.right, plot.bottom),
            ),
            Stroke::default()
                .with_color(ink.scale_alpha(0.22))
                .with_width(1.0),
        );

        let label = |content: String, x: f32, align_x: Horizontal| canvas::Text {
            content,
            position: Point::new(x, 0.0),
            color: ink.scale_alpha(0.45),
            size: Pixels(LABEL_SIZE),
            font: MONOSPACE,
            align_x: align_x.into(),
            ..canvas::Text::default()
        };
        frame.fill_text(label(
            self.metric.format_scale(plot.scale),
            plot.left,
            Horizontal::Left,
        ));
        frame.fill_text(label(
            format!("last {}", self.settings.window.short_label()),
            plot.right,
            Horizontal::Right,
        ));
    }

    fn draw_bars(&self, frame: &mut Frame, plot: &Plot, points: &[Point], color: Color) {
        let step = plot.step();
        let gap = (step * 0.3).clamp(0.0, 3.0);
        let width = (step - gap).max(0.75);
        let radius = (width / 2.0).min(2.0);
        let fill = vertical_gradient(plot, points, color, 0.95, 0.4);

        for point in points {
            let height = plot.bottom - point.y;
            if height < 0.5 {
                continue;
            }
            let bar = Path::rounded_rectangle(
                Point::new(point.x - width / 2.0, point.y),
                Size::new(width, height),
                iced::border::Radius::default()
                    .top_left(radius)
                    .top_right(radius),
            );
            frame.fill(&bar, fill);
        }
    }

    fn draw_hover(
        &self,
        frame: &mut Frame,
        plot: &Plot,
        point: Point,
        index: usize,
        color: Color,
        theme: &Theme,
    ) {
        let palette = theme.extended_palette();
        let ink = palette.background.base.text;

        frame.stroke(
            &Path::line(
                Point::new(point.x, plot.top),
                Point::new(point.x, plot.bottom),
            ),
            Stroke {
                line_dash: LineDash {
                    segments: &[3.0, 3.0],
                    offset: 0,
                },
                ..Stroke::default()
                    .with_color(ink.scale_alpha(0.45))
                    .with_width(1.0)
            },
        );
        frame.fill(
            &Path::circle(point, HOVER_RING),
            palette.background.base.color,
        );
        frame.stroke(
            &Path::circle(point, HOVER_RING),
            Stroke::default().with_color(color).with_width(2.0),
        );

        let seconds_ago = self.samples.len() - 1 - index;
        let age = if seconds_ago == 0 {
            "now".to_string()
        } else {
            format!("{seconds_ago}s ago").replace('0', "O")
        };
        let content = format!(
            "{} {} · {age}",
            self.metric.format(self.samples[index]),
            self.metric.unit()
        );

        let padding = 4.0;
        let width = content.chars().count() as f32 * TOOLTIP_SIZE * MONO_ADVANCE + padding * 2.0;
        let height = TOOLTIP_SIZE + padding * 2.0;
        let mut x = point.x + 8.0;
        if x + width > plot.right {
            x = point.x - 8.0 - width;
        }
        let x = x.max(plot.left);
        let y = plot.top + 2.0;

        let tooltip =
            Path::rounded_rectangle(Point::new(x, y), Size::new(width, height), 3.0.into());
        frame.fill(&tooltip, palette.background.strong.color.scale_alpha(0.95));
        frame.stroke(
            &tooltip,
            Stroke::default()
                .with_color(color.scale_alpha(0.7))
                .with_width(1.0),
        );
        frame.fill_text(canvas::Text {
            content,
            position: Point::new(x + padding, y + height / 2.0),
            color: palette.background.strong.text,
            size: Pixels(TOOLTIP_SIZE),
            font: MONOSPACE,
            align_y: Vertical::Center,
            ..canvas::Text::default()
        });
    }
}

/// A gradient that starts at the highest drawn point, so quiet periods on a
/// large scale still get a visible fill.
fn vertical_gradient(
    plot: &Plot,
    points: &[Point],
    color: Color,
    top_alpha: f32,
    bottom_alpha: f32,
) -> canvas::Fill {
    let peak = points
        .iter()
        .map(|point| point.y)
        .fold(plot.bottom - 1.0, f32::min);
    gradient::Linear::new(Point::new(0.0, peak), Point::new(0.0, plot.bottom))
        .add_stop(0.0, color.scale_alpha(top_alpha))
        .add_stop(1.0, color.scale_alpha(bottom_alpha))
        .into()
}

/// Traces points as straight segments or a Catmull-Rom curve whose control
/// points stay inside the plot so peaks never overshoot the scale or baseline.
fn trace(builder: &mut path::Builder, points: &[Point], smooth: bool, plot: &Plot) {
    builder.move_to(points[0]);
    if !smooth || points.len() < 3 {
        for point in &points[1..] {
            builder.line_to(*point);
        }
        return;
    }

    let last = points.len() - 1;
    for index in 0..last {
        let p0 = points[index.saturating_sub(1)];
        let p1 = points[index];
        let p2 = points[index + 1];
        let p3 = points[(index + 2).min(last)];
        let control_1 = Point::new(
            p1.x + (p2.x - p0.x) / 6.0,
            (p1.y + (p2.y - p0.y) / 6.0).clamp(plot.top, plot.bottom),
        );
        let control_2 = Point::new(
            p2.x - (p3.x - p1.x) / 6.0,
            (p2.y - (p3.y - p1.y) / 6.0).clamp(plot.top, plot.bottom),
        );
        builder.bezier_curve_to(control_1, control_2, p2);
    }
}

#[cfg(test)]
mod tests {
    use super::{HOVER_RING, Metric, NEWEST_HALO, Plot, Sparkline, nice_ceiling};
    use crate::config::{GraphSettings, GraphStyle, GraphWindow};
    use iced::Size;

    #[test]
    fn scale_rounds_up_to_readable_steps() {
        assert_eq!(nice_ceiling(0.0), 1.0);
        assert_eq!(nice_ceiling(f32::NAN), 1.0);
        assert_eq!(nice_ceiling(1.0), 1.0);
        assert_eq!(nice_ceiling(1.3), 1.5);
        assert_eq!(nice_ceiling(2.2), 2.5);
        assert_eq!(nice_ceiling(10.08), 12.0);
        assert_eq!(nice_ceiling(37.0), 40.0);
        assert_eq!(nice_ceiling(7.0), 8.0);
        assert_eq!(nice_ceiling(812.0), 1_000.0);
    }

    fn sparkline(metric: Metric, samples: Vec<f32>, style: GraphStyle) -> Sparkline {
        Sparkline {
            metric,
            samples,
            settings: GraphSettings {
                style,
                window: GraphWindow::ThirtySeconds,
                ..GraphSettings::default()
            },
        }
    }

    #[test]
    fn plot_keeps_the_peak_below_the_top_and_newest_sample_at_the_right_edge() {
        let line = sparkline(Metric::Throughput, vec![3.0, 9.6, 4.0], GraphStyle::Line);
        let plot = Plot::new(Size::new(301.0, 84.0), &line);

        assert_eq!(plot.scale, 12.0);
        assert!(plot.y(9.6) > plot.top);
        assert_eq!(plot.x(2, 3), plot.right);
        assert_eq!(plot.index_at(plot.right, 3), Some(2));
        assert_eq!(plot.index_at(plot.x(0, 3), 3), Some(0));
        // Hovering the empty, older part of the window selects nothing.
        assert_eq!(plot.index_at(plot.left, 3), None);
    }

    #[test]
    fn markers_on_a_zero_newest_value_stay_inside_the_canvas() {
        // The case from the bug report: requests dropping to 0 at the newest sample.
        let size = Size::new(280.0, 84.0);
        let marker_reach = NEWEST_HALO.max(HOVER_RING + 1.0);

        for style in [GraphStyle::Line, GraphStyle::Area, GraphStyle::Bars] {
            for window in [GraphWindow::ThirtySeconds, GraphWindow::FiveMinutes] {
                let mut graph = sparkline(Metric::Requests, vec![2.0, 1.0, 0.0], style);
                graph.settings.window = window;
                let plot = Plot::new(size, &graph);
                let newest = (plot.x(2, 3), plot.y(0.0));

                assert!(
                    newest.1 + marker_reach <= size.height,
                    "{style:?} {window:?}: marker reaches {} past the bottom",
                    newest.1 + marker_reach - size.height
                );
                assert!(
                    newest.0 + marker_reach <= size.width,
                    "{style:?} {window:?}: marker reaches {} past the right edge",
                    newest.0 + marker_reach - size.width
                );
            }
        }
    }

    #[test]
    fn integral_metrics_use_whole_number_scales_and_bars_stay_inside_the_plot() {
        let bars = sparkline(Metric::ActiveDownloads, vec![2.0, 2.0], GraphStyle::Bars);
        let plot = Plot::new(Size::new(120.0, 60.0), &bars);

        assert_eq!(plot.scale, 3.0);
        assert!(plot.x(1, 2) + plot.step() / 2.0 <= plot.right + f32::EPSILON);
        assert_eq!(plot.index_at(plot.x(1, 2), 2), Some(1));
    }

    #[test]
    fn values_are_formatted_for_their_metric() {
        assert_eq!(Metric::Throughput.format(4.256), "4.26");
        assert_eq!(Metric::Throughput.format(42.25), "42.2");
        assert_eq!(Metric::Throughput.format(-1.0), "O.OO");
        assert_eq!(Metric::Requests.format(2.0), "2.O");
        assert_eq!(Metric::ActiveDownloads.format(10.0), "1O");
        assert_eq!(Metric::Throughput.format_scale(20.0), "2O MB/s");
        assert_eq!(Metric::Requests.format_scale(2.5), "2.5 req/s");
        assert_eq!(Metric::ActiveDownloads.format_scale(5.0), "5");
    }
}
