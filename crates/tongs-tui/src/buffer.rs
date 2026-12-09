//! The cell grid a frame is drawn into.
//!
//! One [`Cell`] holds one grapheme cluster. A wide cluster (Hangul, CJK, most emoji) takes two cells: a head that
//! holds the text and a continuation that holds nothing. The grid keeps that pair whole: writing into either half
//! blanks the other, a wide cluster that would not fit before the right edge is not drawn at all (never half of it),
//! and a cell that is a continuation is never printed on its own. The presenter's diff relies on those invariants.

use crate::style::Style;
use crate::text::Line;
use crate::width::{clean, grapheme_width};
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
}

impl Cell {
    const fn blank() -> Cell {
        Cell {
            sym: Sym::One(' '),
            style: Style::DEFAULT,
            width: 1,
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

    /// Whether this is a space in the default style: a cell that looks like erased terminal.
    pub(crate) fn is_blank(&self) -> bool {
        self.width == 1 && self.sym == Sym::One(' ') && self.style == Style::DEFAULT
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
}

impl Buffer {
    /// A blank grid.
    #[must_use]
    pub fn new(width: u16, height: u16) -> Buffer {
        Buffer {
            width,
            height,
            cells: vec![Cell::blank(); usize::from(width) * usize::from(height)],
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

    /// Blanks every cell, keeping the size.
    pub fn clear(&mut self) {
        self.cells.fill(Cell::blank());
    }

    /// A blank grid of another size, reusing the allocation where it can.
    pub fn resize(&mut self, width: u16, height: u16) {
        self.width = width;
        self.height = height;
        self.cells.clear();
        self.cells
            .resize(usize::from(width) * usize::from(height), Cell::blank());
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

    /// Copies one row from another grid (as many cells as both rows hold).
    pub(crate) fn copy_row_from(&mut self, y: u16, from: &Buffer) {
        let start = usize::from(y) * usize::from(self.width);
        if let Some(dst) = self.cells.get_mut(start..start + usize::from(self.width)) {
            for (to, source) in dst.iter_mut().zip(from.row(y)) {
                to.clone_from(source);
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

    fn place(&mut self, x: u16, y: u16, sym: Sym, width: u8, style: Style) {
        self.unwide(x, y);
        if width == 2 {
            self.unwide(x.saturating_add(1), y);
        }
        if let Some(cell) = self.index(x, y).and_then(|i| self.cells.get_mut(i)) {
            *cell = Cell { sym, style, width };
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
        let limit = limit.min(self.width);
        let mut x = x;
        if y >= self.height {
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
            );
            x += width;
        }
        x
    }

    /// Draws text (cleaned first) from column `x` of row `y`, stopping before column `limit`; a cluster that would cross
    /// the limit is not drawn. Returns the column after the last cell drawn.
    pub fn put_str(&mut self, x: u16, y: u16, text: &str, style: Style, limit: u16) -> u16 {
        self.put_clean(x, y, &clean(text), style, limit)
    }

    /// Draws a line of spans from column `x` of row `y` (see [`Buffer::put_str`]); returns the column after the last
    /// cell drawn.
    pub fn put_line(&mut self, x: u16, y: u16, line: &Line, limit: u16) -> u16 {
        let mut x = x;
        for span in line.spans() {
            x = self.put_clean(x, y, span.text(), span.style(), limit);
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
