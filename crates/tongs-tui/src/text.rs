//! Styled text: a [`Span`] is a clean string with one style and a [`Line`] is a row of spans.

use crate::style::Style;
use crate::width::{clean, display_width, grapheme_width};
use unicode_segmentation::UnicodeSegmentation;

/// A run of text in one style. The text is cleaned when the span is made (NFC, no control characters).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    text: String,
    style: Style,
}

impl Span {
    /// A span of `text` in `style`; control characters are replaced and the text is put in NFC.
    #[must_use]
    pub fn new(text: &str, style: Style) -> Span {
        Span {
            text: clean(text),
            style,
        }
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
    pub fn width(&self) -> u16 {
        display_width(&self.text)
    }
}

/// One row of text: spans left to right. A line never holds a newline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    spans: Vec<Span>,
}

impl Line {
    /// An empty line.
    #[must_use]
    pub fn new() -> Line {
        Line { spans: Vec::new() }
    }

    /// A line of one span.
    #[must_use]
    pub fn styled(text: &str, style: Style) -> Line {
        Line {
            spans: vec![Span::new(text, style)],
        }
    }

    /// Adds a span at the end.
    pub fn push(&mut self, span: Span) {
        if !span.text.is_empty() {
            self.spans.push(span);
        }
    }

    /// Adds text this crate built from characters it knows are printable (a rule, a bar), skipping the cleaning a span
    /// of outside text gets: these rows are drawn every frame.
    pub(crate) fn push_known(&mut self, text: String, style: Style) {
        if !text.is_empty() {
            self.spans.push(Span { text, style });
        }
    }

    /// Adds text in a style at the end.
    pub fn push_text(&mut self, text: &str, style: Style) {
        self.push(Span::new(text, style));
    }

    /// Adds every span of `other` at the end.
    pub fn append(&mut self, other: &Line) {
        for span in &other.spans {
            self.push(span.clone());
        }
    }

    /// The spans.
    #[must_use]
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// The width in cells.
    #[must_use]
    pub fn width(&self) -> u16 {
        self.spans
            .iter()
            .fold(0u16, |sum, span| sum.saturating_add(span.width()))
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
        if self.width() <= max {
            return self.clone();
        }
        let keep = max.saturating_sub(1);
        let mut out = Line::new();
        let mut used = 0u16;
        let mut last_style = Style::DEFAULT;
        'spans: for span in &self.spans {
            let mut taken = String::new();
            for grapheme in span.text.graphemes(true) {
                let width = grapheme_width(grapheme);
                if used.saturating_add(width) > keep {
                    out.push(Span {
                        text: taken,
                        style: span.style,
                    });
                    last_style = span.style;
                    break 'spans;
                }
                used = used.saturating_add(width);
                taken.push_str(grapheme);
            }
            last_style = span.style;
            out.push(Span {
                text: taken,
                style: span.style,
            });
        }
        if max > 0 {
            out.push(Span {
                text: "…".to_owned(),
                style: last_style,
            });
        }
        out
    }
}

impl From<Span> for Line {
    fn from(span: Span) -> Line {
        Line { spans: vec![span] }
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
