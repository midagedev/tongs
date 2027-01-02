use std::sync::Arc;

use crate::esc::safe_href;
use crate::style::{Color, Palette, Style, Tint};
use crate::width::{WIDEST, clean, display_width, grapheme_width};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    text: String,
    style: Style,
    width: u16,
    href: Option<Arc<str>>,
}

impl Span {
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

    pub(crate) fn known(text: String, style: Style) -> Span {
        let width = display_width(&text);
        Span {
            text,
            style,
            width,
            href: None,
        }
    }

    #[must_use]
    pub fn with_href(mut self, url: &str) -> Span {
        if safe_href(url) {
            self.href = Some(Arc::from(url));
        }
        self
    }

    pub(crate) fn with_arc_href(mut self, href: Option<Arc<str>>) -> Span {
        self.href = href;
        self
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn style(&self) -> Style {
        self.style
    }

    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }

    #[must_use]
    pub fn href(&self) -> Option<&str> {
        self.href.as_deref()
    }

    pub(crate) fn href_arc(&self) -> Option<&Arc<str>> {
        self.href.as_ref()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    spans: Vec<Span>,
    width: u16,
    fill: Color,
}

impl Line {
    #[must_use]
    pub fn new() -> Line {
        Line {
            spans: Vec::new(),
            width: 0,
            fill: Color::Default,
        }
    }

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

    pub fn push(&mut self, span: Span) {
        if !span.text.is_empty() {
            self.width = self.width.saturating_add(span.width).min(WIDEST);
            self.spans.push(span);
        }
    }

    pub(crate) fn push_known(&mut self, text: String, style: Style) {
        if !text.is_empty() {
            self.push(Span::known(text, style));
        }
    }

    pub(crate) fn push_measured(&mut self, text: String, style: Style, width: u16) {
        if !text.is_empty() {
            self.push(Span {
                text,
                style,
                width,
                href: None,
            });
        }
    }

    pub fn push_text(&mut self, text: &str, style: Style) {
        self.push(Span::new(text, style));
    }

    pub fn push_link(&mut self, text: &str, style: Style, url: &str) {
        self.push(Span::new(text, style).with_href(url));
    }

    pub fn append(&mut self, other: &Line) {
        for span in &other.spans {
            self.push(span.clone());
        }
    }

    pub(crate) fn pad_surface(&mut self, width: u16, tint: Tint, palette: Palette) {
        if palette.tint(tint) == Color::Default {
            return;
        }
        let pad = width.saturating_sub(self.width);
        if pad > 0 {
            self.push_known(" ".repeat(usize::from(pad)), palette.surface_style(tint));
        }
    }

    #[must_use]
    pub(crate) fn with_row_tint(mut self, tint: Tint, palette: Palette) -> Line {
        self.fill = palette.tint(tint);
        self
    }

    #[must_use]
    pub(crate) const fn with_fill_color(mut self, fill: Color) -> Line {
        self.fill = fill;
        self
    }

    #[must_use]
    pub(crate) const fn fill(&self) -> Color {
        self.fill
    }

    #[must_use]
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    #[must_use]
    pub fn plain(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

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
