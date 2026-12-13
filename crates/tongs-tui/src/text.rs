//! Styled text: a [`Span`] is a clean string with one style and a [`Line`] is a row of spans.

use std::sync::Arc;

use crate::esc::safe_href;
use crate::style::{Color, Palette, Style, Tint};
use crate::width::{clean, display_width, grapheme_width};
use unicode_segmentation::UnicodeSegmentation;

/// A run of text in one style, optionally carrying a validated OSC 8 hyperlink target. The text is cleaned when the
/// span is made (NFC, no control characters) and its display width is computed once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    text: String,
    style: Style,
    width: u16,
    href: Option<Arc<str>>,
}

impl Span {
    /// A span of `text` in `style`; control characters are replaced and the text is put in NFC.
    #[must_use]
    pub fn new(text: &str, style: Style) -> Span {
        let text = clean(text);
        let width = display_width(&text);
        Span {
            text,
            style,
            width,
            href: None,
        }
    }

    /// A span built from text already known to be clean and NFC.
    pub(crate) fn known(text: String, style: Style) -> Span {
        let width = display_width(&text);
        Span {
            text,
            style,
            width,
            href: None,
        }
    }

    /// Attaches an OSC 8 hyperlink target to this span when `url` is safe (`http://`, `https://`, `file://`, or
    /// `mailto:` with no control characters or whitespace); unsafe URLs are ignored.
    #[must_use]
    pub fn with_href(mut self, url: &str) -> Span {
        if safe_href(url) {
            self.href = Some(Arc::from(url));
        }
        self
    }

    /// Attaches a pre-validated shared hyperlink target.
    pub(crate) fn with_arc_href(mut self, href: Option<Arc<str>>) -> Span {
        self.href = href;
        self
    }

    /// The text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The style.
    #[must_use]
    pub fn style(&self) -> Style {
        self.style
    }

    /// The width in cells.
    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// The hyperlink target, if any.
    #[must_use]
    pub fn href(&self) -> Option<&str> {
        self.href.as_deref()
    }

    /// The shared hyperlink target, if any.
    pub(crate) fn href_arc(&self) -> Option<&Arc<str>> {
        self.href.as_ref()
    }
}

/// One row of text: spans left to right. A line never holds a newline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    spans: Vec<Span>,
    width: u16,
    fill: Color,
}

impl Line {
    /// An empty line.
    #[must_use]
    pub fn new() -> Line {
        Line {
            spans: Vec::new(),
            width: 0,
            fill: Color::Default,
        }
    }

    /// A line of one span.
    #[must_use]
    pub fn styled(text: &str, style: Style) -> Line {
        let span = Span::new(text, style);
        if span.text.is_empty() {
            return Line::new();
        }
        let width = span.width;
        Line {
            spans: vec![span],
            width,
            fill: Color::Default,
        }
    }

    /// Adds a span at the end.
    pub fn push(&mut self, span: Span) {
        if !span.text.is_empty() {
            self.width = self.width.saturating_add(span.width);
            self.spans.push(span);
        }
    }

    /// Adds text this crate built from characters it knows are printable (a rule, a bar), skipping the cleaning a span
    /// of outside text gets: these rows are drawn every frame.
    pub(crate) fn push_known(&mut self, text: String, style: Style) {
        if !text.is_empty() {
            self.push(Span::known(text, style));
        }
    }

    /// Adds text in a style at the end.
    pub fn push_text(&mut self, text: &str, style: Style) {
        self.push(Span::new(text, style));
    }

    /// Adds clickable text in a style at the end (OSC 8 hyperlink when `url` is safe).
    pub fn push_link(&mut self, text: &str, style: Style, url: &str) {
        self.push(Span::new(text, style).with_href(url));
    }

    /// Adds every span of `other` at the end.
    pub fn append(&mut self, other: &Line) {
        for span in &other.spans {
            self.push(span.clone());
        }
    }

    /// Pads this line with spaces painted in `tint` up to `width` when `palette` renders surfaces; does nothing when
    /// surfaces are off or the terminal depth emits no backgrounds.
    pub(crate) fn pad_surface(&mut self, width: u16, tint: Tint, palette: Palette) {
        if palette.tint(tint) == Color::Default {
            return;
        }
        let pad = width.saturating_sub(self.width);
        if pad > 0 {
            self.push_known(" ".repeat(usize::from(pad)), palette.surface_style(tint));
        }
    }

    /// Paints the tail of this row to the right edge with `tint` when `palette` renders surfaces, without adding
    /// trailing spaces to [`Line::plain`] or terminal scrollback (committed lines use BCE `EL 0`).
    #[must_use]
    pub(crate) fn with_row_tint(mut self, tint: Tint, palette: Palette) -> Line {
        self.fill = palette.tint(tint);
        self
    }

    /// Sets the row tail fill colour directly (used when wrapping an inner line inside a card row).
    #[must_use]
    pub(crate) const fn with_fill_color(mut self, fill: Color) -> Line {
        self.fill = fill;
        self
    }

    /// Background colour used to fill the row past its last span (`Color::Default` when none).
    #[must_use]
    pub(crate) const fn fill(&self) -> Color {
        self.fill
    }

    /// The spans.
    #[must_use]
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// The width in cells.
    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// Whether the line has no text.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// The text without styles.
    #[must_use]
    pub fn plain(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

    /// This line cut to `max` cells; when it is cut, the last cell is an ellipsis in the style of the cut text.
    #[must_use]
    pub fn truncated(&self, max: u16) -> Line {
        if self.width <= max {
            return self.clone();
        }
        let keep = max.saturating_sub(1);
        let mut out = Line::new();
        let mut used = 0u16;
        let mut last_style = Style::DEFAULT;
        'spans: for span in &self.spans {
            if used.saturating_add(span.width) <= keep {
                used = used.saturating_add(span.width);
                last_style = span.style;
                out.push(span.clone());
                continue;
            }
            let mut taken = String::new();
            let mut taken_w = 0u16;
            for grapheme in span.text.graphemes(true) {
                let width = grapheme_width(grapheme);
                if used.saturating_add(width) > keep {
                    if !taken.is_empty() {
                        out.push(Span {
                            text: taken,
                            style: span.style,
                            width: taken_w,
                            href: span.href.clone(),
                        });
                    }
                    last_style = span.style;
                    break 'spans;
                }
                used = used.saturating_add(width);
                taken_w = taken_w.saturating_add(width);
                taken.push_str(grapheme);
            }
            last_style = span.style;
            if !taken.is_empty() {
                out.push(Span {
                    text: taken,
                    style: span.style,
                    width: taken_w,
                    href: span.href.clone(),
                });
            }
        }
        if max > 0 {
            out.push(Span {
                text: "…".to_owned(),
                style: last_style,
                width: 1,
                href: None,
            });
        }
        out.fill = self.fill;
        out
    }
}

impl From<Span> for Line {
    fn from(span: Span) -> Line {
        if span.text.is_empty() {
            return Line::new();
        }
        let width = span.width;
        Line {
            spans: vec![span],
            width,
            fill: Color::Default,
        }
    }
}

/// The first of `forms` that fits `width`, or the last one cut to it.
pub(crate) fn first_fitting(forms: impl IntoIterator<Item = Line>, width: u16) -> Line {
    let mut last = Line::new();
    for form in forms {
        if form.width() <= width {
            return form;
        }
        last = form;
    }
    last.truncated(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Attrs, Color};

    #[test]
    fn truncate_keeps_style_and_adds_an_ellipsis() {
        let accent = Style::DEFAULT.fg(Color::Ansi(3));
        let mut line = Line::styled("ab", Style::DEFAULT);
        line.push_text("한글한글", accent);
        let cut = line.truncated(6);
        assert_eq!(
            cut.plain(),
            "ab한…",
            "four cells of text, then the ellipsis: a third wide syllable would need cell six: {cut:?}"
        );
        assert!(cut.width() <= 6, "never wider than asked");
        assert_eq!(
            cut.spans().last().map(Span::style),
            Some(accent),
            "the ellipsis takes the cut span's style"
        );
        assert!(
            line.truncated(40).plain() == line.plain(),
            "a line that fits is returned whole"
        );
    }

    #[test]
    fn truncate_to_zero_and_one() {
        let line = Line::styled("hello", Style::DEFAULT.bold());
        assert_eq!(line.truncated(0).width(), 0, "zero cells hold nothing");
        assert_eq!(
            line.truncated(1).plain(),
            "…",
            "one cell holds the ellipsis alone"
        );
        assert!(
            Style::DEFAULT.bold().attrs.contains(Attrs::BOLD),
            "bold is an attribute"
        );
    }

    #[test]
    fn span_text_is_clean() {
        let span = Span::new("x\x1b[31my", Style::DEFAULT);
        assert!(
            !span.text().contains('\x1b'),
            "an escape byte must not survive into a span"
        );
    }
}
