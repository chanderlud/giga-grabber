//! Single-line text that ends with an ellipsis when it is wider than its space.

use iced::advanced::layout::{self, Layout};
use iced::advanced::text::{self as core_text, Paragraph as _, paragraph};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Text, renderer};
use iced::alignment::Vertical;
use iced::widget::text::{self, Format, Wrapping};
use iced::{Element, Font, Length, Pixels, Rectangle, Size, mouse};
use std::borrow::Cow;

const ELLIPSIS: char = '…';

/// A one-line label for file names and other text that may be too long for
/// its column. Overflowing text is cut at a character boundary and ends in an
/// ellipsis, so the reader can tell it continues.
pub(crate) struct EllipsizedText<'a> {
    content: &'a str,
    format: Format<Font>,
}

impl<'a> EllipsizedText<'a> {
    pub(crate) fn new(content: &'a str) -> Self {
        Self {
            content,
            format: Format {
                wrapping: Wrapping::None,
                ..Format::default()
            },
        }
    }

    pub(crate) fn width(mut self, width: impl Into<Length>) -> Self {
        self.format.width = width.into();
        self
    }

    pub(crate) fn height(mut self, height: impl Into<Length>) -> Self {
        self.format.height = height.into();
        self
    }

    pub(crate) fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.format.size = Some(size.into());
        self
    }

    pub(crate) fn align_y(mut self, align_y: Vertical) -> Self {
        self.format.align_y = align_y;
        self
    }
}

/// Paragraph state plus the last fitted label, so the once-a-second refresh
/// does not re-measure names whose width and size are unchanged.
struct State<P: core_text::Paragraph> {
    paragraph: paragraph::Plain<P>,
    fitted: Option<Fitted>,
}

impl<P: core_text::Paragraph> Default for State<P> {
    fn default() -> Self {
        Self {
            paragraph: paragraph::Plain::default(),
            fitted: None,
        }
    }
}

struct Fitted {
    content: String,
    max_width: f32,
    size: Pixels,
    label: String,
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for EllipsizedText<'_>
where
    Renderer: core_text::Renderer<Font = Font>,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State<Renderer::Paragraph>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::<Renderer::Paragraph>::default())
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: self.format.width,
            height: self.format.height,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State<Renderer::Paragraph>>();
        let max_width = limits.width(self.format.width).max().width;
        let size = self.format.size.unwrap_or_else(|| renderer.default_size());
        let font = self.format.font.unwrap_or_else(|| renderer.default_font());

        let cached = state.fitted.as_ref().is_some_and(|fitted| {
            fitted.content == self.content && fitted.max_width == max_width && fitted.size == size
        });
        if !cached {
            let format = self.format;
            let label = fit(self.content, max_width, |candidate| {
                Renderer::Paragraph::with_text(Text {
                    content: candidate,
                    bounds: Size::INFINITE,
                    size,
                    line_height: format.line_height,
                    font,
                    align_x: core_text::Alignment::Default,
                    align_y: Vertical::Top,
                    shaping: format.shaping,
                    wrapping: Wrapping::None,
                })
                .min_width()
            })
            .into_owned();
            state.fitted = Some(Fitted {
                content: self.content.to_owned(),
                max_width,
                size,
                label,
            });
        }

        let label = state
            .fitted
            .as_ref()
            .map_or(self.content, |fitted| fitted.label.as_str());
        text::layout(&mut state.paragraph, renderer, limits, label, self.format)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        defaults: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State<Renderer::Paragraph>>();
        text::draw(
            renderer,
            defaults,
            layout.bounds(),
            state.paragraph.raw(),
            text::Style::default(),
            viewport,
        );
    }
}

impl<'a, Message, Theme, Renderer> From<EllipsizedText<'a>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: core_text::Renderer<Font = Font> + 'a,
{
    fn from(text: EllipsizedText<'a>) -> Self {
        Element::new(text)
    }
}

/// Returns content unchanged when it fits in max_width, otherwise the longest
/// prefix (cut at a character boundary, trailing whitespace removed) that fits
/// with an ellipsis appended. measure returns the rendered width of a string.
fn fit<'a>(content: &'a str, max_width: f32, measure: impl Fn(&str) -> f32) -> Cow<'a, str> {
    if measure(content) <= max_width {
        return Cow::Borrowed(content);
    }

    // Byte offsets of every character boundary after the first character.
    let ends: Vec<usize> = content
        .char_indices()
        .skip(1)
        .map(|(index, _)| index)
        .collect();
    let candidate = |end: usize| format!("{}{ELLIPSIS}", content[..end].trim_end());

    // Prefix widths only grow with length, so binary search the longest one that fits.
    let (mut low, mut high) = (0, ends.len());
    while low < high {
        let middle = (low + high).div_ceil(2);
        if measure(&candidate(ends[middle - 1])) <= max_width {
            low = middle;
        } else {
            high = middle - 1;
        }
    }

    Cow::Owned(if low == 0 {
        ELLIPSIS.to_string()
    } else {
        candidate(ends[low - 1])
    })
}

#[cfg(test)]
mod tests {
    use super::fit;

    /// Every character is one unit wide, like a monospace font.
    fn monospace(text: &str) -> f32 {
        text.chars().count() as f32
    }

    #[test]
    fn names_that_fit_are_unchanged() {
        assert_eq!(fit("PyQT5.7.1.7z", 12.0, monospace), "PyQT5.7.1.7z");
        assert_eq!(fit("", 0.0, monospace), "");
    }

    #[test]
    fn long_names_end_in_an_ellipsis_that_fits() {
        let label = fit("ct_train_1007_image.nii.gz", 14.0, monospace);

        assert_eq!(label, "ct_train_1007…");
        assert_eq!(monospace(&label), 14.0);
    }

    #[test]
    fn whitespace_before_the_ellipsis_is_trimmed() {
        assert_eq!(
            fit("Lecture 07 - Ownership.mkv", 9.0, monospace),
            "Lecture…"
        );
    }

    #[test]
    fn multibyte_names_are_cut_on_character_boundaries() {
        assert_eq!(
            fit("Überarbeitung — 2026 年度.mkv", 16.0, monospace),
            "Überarbeitung —…"
        );
        assert_eq!(fit("🎵🎶🎵🎶.flac", 4.0, monospace), "🎵🎶🎵…");
    }

    #[test]
    fn proportional_widths_use_the_measured_width() {
        // Wide capitals take more room than narrow lowercase letters.
        let proportional = |text: &str| {
            text.chars()
                .map(|c| if c.is_uppercase() { 2.0 } else { 1.0 })
                .sum()
        };

        assert_eq!(fit("WWWWiiii", 6.0, proportional), "WW…");
        assert_eq!(fit("iiiiWWWW", 6.0, proportional), "iiii…");
        assert_eq!(fit("iiiiWWWW", 7.0, proportional), "iiiiW…");
    }

    #[test]
    fn no_room_leaves_only_the_ellipsis() {
        assert_eq!(fit("Python3.9_bin_dirty.7z", 1.0, monospace), "…");
        assert_eq!(fit("Python3.9_bin_dirty.7z", 0.0, monospace), "…");
    }
}
