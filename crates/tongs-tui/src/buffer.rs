//! The cell grid a frame is drawn into.
//!
//! One [`Cell`] holds one grapheme cluster. A wide cluster (Hangul, CJK, most emoji) takes two cells: a head that
//! holds the text and a continuation that holds nothing. The grid keeps that pair whole: writing into either half
//! blanks the other, a wide cluster that would not fit before the right edge is not drawn at all (never half of it),
//! and a cell that is a continuation is never printed on its own. The presenter's diff relies on those invariants.

use std::sync::Arc;

use crate::style::{Color, Style};
use crate::text::Line;
use crate::width::{clean_cow, grapheme_width, is_printable_ascii};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Sym {
    One(char),
    Many(Box<str>),
}

impl Sym {
    fn of(grapheme: &str) -> Sym {
        let mut chars = grapheme.chars();
        match (chars.next(), chars.next()) {
            (Some(only), None) => Sym::One(only),
            (Some(_) | None, _) => Sym::Many(grapheme.into()),
        }
    }
}

/// One cell of the grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    sym: Sym,
    style: Style,
    /// 1 for an ordinary cell, 2 for the head of a wide cluster, 0 for its continuation.
    width: u8,
    /// 1-based index into [`Buffer::links`]; 0 means no hyperlink.
    link: u16,
}

impl Cell {
    const fn blank() -> Cell {
        Cell {
            sym: Sym::One(' '),
            style: Style::DEFAULT,
            width: 1,
            link: 0,
        }
    }

    /// The text of the cell (a space for a blank, nothing for the continuation of a wide cluster).
    #[must_use]
    pub fn text(&self) -> String {
        match (&self.sym, self.width) {
            (_, 0) => String::new(),
            (Sym::One(c), _) => c.to_string(),
            (Sym::Many(text), _) => text.to_string(),
        }
    }

    /// The style.
    #[must_use]
    pub fn style(&self) -> Style {
        self.style
    }

    /// 1 for an ordinary cell, 2 for the head of a wide cluster, 0 for the continuation half of one.
    #[must_use]
    pub fn width(&self) -> u8 {
        self.width
    }

    /// Whether this is a space in the default style with no hyperlink: a cell that looks like erased terminal.
    pub(crate) fn is_blank(&self) -> bool {
        self.width == 1
            && self.sym == Sym::One(' ')
            && self.style == Style::DEFAULT
            && self.link == 0
    }

    /// Whether two cells have the same glyph, style, and width (ignoring link table index).
    pub(crate) fn same_visual(&self, other: &Cell) -> bool {
        self.width == other.width && self.style == other.style && self.sym == other.sym
    }

    /// Whether printing this cell can leave the terminal's cursor somewhere other than the width predicts
    /// (a cluster of several code points: ZWJ sequences, variation selectors, accents).
    pub(crate) fn needs_resync(&self) -> bool {
        matches!(self.sym, Sym::Many(_))
    }

    pub(crate) fn push_utf8(&self, out: &mut Vec<u8>) {
        match &self.sym {
            Sym::One(c) => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            Sym::Many(text) => out.extend_from_slice(text.as_bytes()),
        }
    }
}

/// A grid of cells, `width` columns by `height` rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Buffer {
    width: u16,
    height: u16,
    cells: Vec<Cell>,
    links: Vec<Arc<str>>,
}

impl Buffer {
    /// A blank grid.
    #[must_use]
    pub fn new(width: u16, height: u16) -> Buffer {
        Buffer {
            width,
            height,
            cells: vec![Cell::blank(); usize::from(width) * usize::from(height)],
            links: Vec::new(),
        }
    }

    /// The number of columns.
    #[must_use]
    pub fn width(&self) -> u16 {
        self.width
    }

    /// The number of rows.
    #[must_use]
    pub fn height(&self) -> u16 {
        self.height
    }

    /// Whether any hyperlink is interned in this grid.
    pub(crate) fn has_links(&self) -> bool {
        !self.links.is_empty()
    }

    /// The hyperlink target attached to `cell`, if any.
    pub(crate) fn link_of(&self, cell: &Cell) -> Option<&str> {
        let idx = cell.link.checked_sub(1)?;
        self.links.get(usize::from(idx)).map(AsRef::as_ref)
    }

    /// Interns `href` in this buffer's link table, returning its 1-based index (0 when absent or table full).
    fn intern_link(&mut self, href: Option<&Arc<str>>) -> u16 {
        let Some(url) = href else {
            return 0;
        };
        if let Some(pos) = self.links.iter().position(|existing| existing == url) {
            return u16::try_from(pos + 1).unwrap_or(0);
        }
        if self.links.len() >= 256 && !self.cells.iter().any(|cell| cell.link != 0) {
            self.links.clear();
        }
        if self.links.len() >= usize::from(u16::MAX) {
            return 0;
        }
        self.links.push(Arc::clone(url));
        u16::try_from(self.links.len()).unwrap_or(0)
    }

    /// Blanks every cell, keeping the size.
    pub fn clear(&mut self) {
        self.cells.fill(Cell::blank());
        self.links.clear();
    }

    /// A blank grid of another size, reusing the allocation where it can.
    pub fn resize(&mut self, width: u16, height: u16) {
        if self.width == width && self.height == height {
            self.clear();
            return;
        }
        self.width = width;
        self.height = height;
        self.cells.clear();
        self.cells
            .resize(usize::from(width) * usize::from(height), Cell::blank());
        self.links.clear();
    }

    /// Changes the number of rows, keeping the rows that remain and blanking new ones.
    pub(crate) fn set_height(&mut self, height: u16) {
        self.height = height;
        self.cells
            .resize(usize::from(self.width) * usize::from(height), Cell::blank());
    }

    fn index(&self, x: u16, y: u16) -> Option<usize> {
        (x < self.width && y < self.height)
            .then(|| usize::from(y) * usize::from(self.width) + usize::from(x))
    }

    /// The cell at a column and a row.
    #[must_use]
    pub fn cell(&self, x: u16, y: u16) -> Option<&Cell> {
        self.index(x, y).and_then(|i| self.cells.get(i))
    }

    /// One row of cells (empty when the row is outside the grid).
    #[must_use]
    pub fn row(&self, y: u16) -> &[Cell] {
        let start = usize::from(y) * usize::from(self.width);
        self.cells
            .get(start..start + usize::from(self.width))
            .unwrap_or(&[])
    }

    /// Copies one row from another grid (as many cells as both rows hold), re-interning any hyperlink targets.
    pub(crate) fn copy_row_from(&mut self, y: u16, from: &Buffer) {
        let start = usize::from(y) * usize::from(self.width);
        let len = usize::from(self.width);
        let src_row = from.row(y);
        if !from.has_links() {
            if let Some(dst) = self.cells.get_mut(start..start + len) {
                for (to, source) in dst.iter_mut().zip(src_row) {
                    to.clone_from(source);
                }
            }
            return;
        }
        let mut last_src = 0u16;
        let mut last_dst = 0u16;
        let count = len.min(src_row.len());
        for i in 0..count {
            let Some(source) = src_row.get(i) else {
                break;
            };
            let mapped_link = if source.link == 0 {
                0
            } else if source.link == last_src {
                last_dst
            } else {
                let url = source
                    .link
                    .checked_sub(1)
                    .and_then(|idx| from.links.get(usize::from(idx)));
                let mapped = self.intern_link(url);
                last_src = source.link;
                last_dst = mapped;
                mapped
            };
            if let Some(to) = self.cells.get_mut(start + i) {
                to.clone_from(source);
                to.link = mapped_link;
            }
        }
    }

    /// The text of a row: wide clusters once, trailing blanks trimmed.
    #[must_use]
    pub fn row_text(&self, y: u16) -> String {
        let text: String = self.row(y).iter().map(Cell::text).collect();
        text.trim_end().to_owned()
    }

    fn width_at(&self, x: u16, y: u16) -> u8 {
        self.cell(x, y).map_or(1, |cell| cell.width)
    }

    fn blank_at(&mut self, x: u16, y: u16) {
        if let Some(cell) = self.index(x, y).and_then(|i| self.cells.get_mut(i)) {
            *cell = Cell::blank();
        }
    }

    /// Before a cell is overwritten: if it is half of a wide cluster, the other half becomes blank.
    fn unwide(&mut self, x: u16, y: u16) {
        match self.width_at(x, y) {
            0 => {
                if let Some(head) = x.checked_sub(1) {
                    self.blank_at(head, y);
                }
            }
            2 => self.blank_at(x.saturating_add(1), y),
            _ => {}
        }
    }

    fn place(&mut self, x: u16, y: u16, sym: Sym, width: u8, style: Style, link: u16) {
        self.unwide(x, y);
        if width == 2 {
            self.unwide(x.saturating_add(1), y);
        }
        if let Some(cell) = self.index(x, y).and_then(|i| self.cells.get_mut(i)) {
            *cell = Cell {
                sym,
                style,
                width,
                link,
            };
        }
        if width == 2
            && let Some(cell) = self
                .index(x.saturating_add(1), y)
                .and_then(|i| self.cells.get_mut(i))
        {
            *cell = Cell {
                sym: Sym::One(' '),
                style,
                width: 0,
                link,
            };
        }
    }

    /// Draws already-clean text from column `x` of row `y`, stopping before column `limit` (exclusive). A cluster
    /// that would cross the limit is not drawn. Returns the column after the last cell drawn.
    pub(crate) fn put_clean(
        &mut self,
        x: u16,
        y: u16,
        text: &str,
        style: Style,
        limit: u16,
    ) -> u16 {
        self.put_clean_linked(x, y, text, style, 0, limit)
    }

    fn put_clean_linked(
        &mut self,
        x: u16,
        y: u16,
        text: &str,
        style: Style,
        link: u16,
        limit: u16,
    ) -> u16 {
        let limit = limit.min(self.width);
        let mut x = x;
        if y >= self.height || x >= limit {
            return x;
        }
        if is_printable_ascii(text) {
            let take = text.len().min(usize::from(limit - x));
            let row_base = usize::from(y) * usize::from(self.width);
            let start = row_base + usize::from(x);
            let end = start + take;
            let bytes = text.as_bytes().get(..take).unwrap_or(&[]);
            // When every cell in the span is width 1 (always true on a freshly cleared frame), write directly without
            // checking or blanking wide-cluster neighbours.
            let plain_run = self
                .cells
                .get(start..end)
                .is_some_and(|slice| slice.iter().all(|cell| cell.width == 1));
            if plain_run && let Some(dst) = self.cells.get_mut(start..end) {
                for (cell, &byte) in dst.iter_mut().zip(bytes) {
                    *cell = Cell {
                        sym: Sym::One(char::from(byte)),
                        style,
                        width: 1,
                        link,
                    };
                }
                return x.saturating_add(u16::try_from(take).unwrap_or(u16::MAX));
            }
            for &byte in bytes {
                self.place(x, y, Sym::One(char::from(byte)), 1, style, link);
                x += 1;
            }
            return x;
        }
        for grapheme in text.graphemes(true) {
            let width = grapheme_width(grapheme);
            if width == 0 {
                continue;
            }
            if x.saturating_add(width) > limit {
                break;
            }
            self.place(
                x,
                y,
                Sym::of(grapheme),
                u8::try_from(width).unwrap_or(1),
                style,
                link,
            );
            x += width;
        }
        x
    }

    /// Draws text (cleaned first) from column `x` of row `y`, stopping before column `limit`; a cluster that would cross
    /// the limit is not drawn. Returns the column after the last cell drawn.
    pub fn put_str(&mut self, x: u16, y: u16, text: &str, style: Style, limit: u16) -> u16 {
        let cleaned = clean_cow(text);
        self.put_clean_linked(x, y, &cleaned, style, 0, limit)
    }

    /// Fills columns `from..end` on row `y` with space cells painted in `style`.
    fn fill_blank(&mut self, from: u16, y: u16, end: u16, style: Style) {
        let end = end.min(self.width);
        if y >= self.height || from >= end {
            return;
        }
        let row_base = usize::from(y) * usize::from(self.width);
        let start = row_base + usize::from(from);
        let stop = row_base + usize::from(end);
        let plain_run = self
            .cells
            .get(start..stop)
            .is_some_and(|slice| slice.iter().all(|cell| cell.width == 1));
        if plain_run && let Some(dst) = self.cells.get_mut(start..stop) {
            dst.fill(Cell {
                sym: Sym::One(' '),
                style,
                width: 1,
                link: 0,
            });
            return;
        }
        for col in from..end {
            self.place(col, y, Sym::One(' '), 1, style, 0);
        }
    }

    /// Draws a line of spans from column `x` of row `y` (see [`Buffer::put_str`]); returns the column after the last
    /// cell drawn. When `line` carries a row surface fill, the remaining cells up to `limit` are painted in that
    /// background without advancing the returned column.
    pub fn put_line(&mut self, x: u16, y: u16, line: &Line, limit: u16) -> u16 {
        let mut x = x;
        for span in line.spans() {
            let href_id = self.intern_link(span.href_arc());
            x = self.put_clean_linked(x, y, span.text(), span.style(), href_id, limit);
        }
        let fill = line.fill();
        if fill != Color::Default {
            self.fill_blank(x, y, limit, Style::DEFAULT.bg(fill));
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_cluster_takes_a_head_and_a_continuation() {
        let mut buf = Buffer::new(6, 1);
        let end = buf.put_str(0, 0, "한a", Style::DEFAULT, 6);
        assert_eq!(end, 3, "a wide syllable and a letter fill three cells");
        assert_eq!(buf.cell(0, 0).map(Cell::width), Some(2), "the head");
        assert_eq!(buf.cell(1, 0).map(Cell::width), Some(0), "the continuation");
        assert_eq!(
            buf.row_text(0),
            "한a",
            "the text reads without the continuation"
        );
    }

    #[test]
    fn wide_cluster_at_the_right_edge_is_not_half_drawn() {
        let mut buf = Buffer::new(3, 1);
        let end = buf.put_str(0, 0, "a한", Style::DEFAULT, 3);
        assert_eq!(end, 3, "a, then a syllable that fits in cells 1 and 2");
        let mut buf = Buffer::new(2, 1);
        let end = buf.put_str(0, 0, "a한", Style::DEFAULT, 2);
        assert_eq!(end, 1, "only one cell is left for a two-cell syllable");
        assert_eq!(
            buf.row_text(0),
            "a",
            "the syllable is dropped whole, never cut"
        );
    }

    #[test]
    fn overwriting_half_a_wide_cluster_blanks_the_other_half() {
        let mut buf = Buffer::new(4, 1);
        buf.put_str(0, 0, "한글", Style::DEFAULT, 4);
        buf.put_str(1, 0, "x", Style::DEFAULT, 4);
        assert_eq!(
            buf.row_text(0),
            " x글",
            "writing on the continuation blanks the head: {:?}",
            buf.row_text(0)
        );
        buf.put_str(0, 0, "한", Style::DEFAULT, 4);
        assert_eq!(buf.row_text(0), "한글", "a new wide head restores the pair");
        buf.put_str(2, 0, "yz", Style::DEFAULT, 4);
        assert_eq!(
            buf.row_text(0),
            "한yz",
            "overwriting a head blanks its continuation"
        );
    }

    #[test]
    fn control_characters_never_reach_a_cell() {
        let mut buf = Buffer::new(8, 1);
        buf.put_str(0, 0, "a\x1bb", Style::DEFAULT, 8);
        assert!(
            !buf.row_text(0).contains('\x1b'),
            "an ESC byte must not be a cell: {:?}",
            buf.row_text(0)
        );
        assert!(
            buf.row_text(0).contains('\u{241b}'),
            "it is shown as its symbol, so the text still reads: {:?}",
            buf.row_text(0)
        );
    }
}
