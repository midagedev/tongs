//! Shared test support: a terminal emulator (the `vt100` crate) the presenter's bytes are fed to, and a small
//! deterministic generator. What these helpers report is what a person looking at the terminal would see.

use std::num::NonZeroU16;

pub(crate) struct Term {
    parser: vt100::Parser,
    cols: u16,
    rows: u16,
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap()
}

impl Term {
    pub(crate) fn new(cols: u16, rows: u16) -> Term {
        Term {
            parser: vt100::Parser::new(nz(rows), nz(cols), 5000),
            cols,
            rows,
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub(crate) fn resize(&mut self, cols: u16, rows: u16) {
        self.parser.screen_mut().set_size(nz(rows), nz(cols));
        self.cols = cols;
        self.rows = rows;
    }

    /// The visible screen, one string per row, trailing blanks trimmed.
    pub(crate) fn screen_rows(&self) -> Vec<String> {
        self.parser
            .screen()
            .rows(0, self.cols)
            .take(usize::from(self.rows))
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    /// The scrollback and the screen as one list of rows, oldest first, trailing blank rows dropped.
    pub(crate) fn all_lines(&mut self) -> Vec<String> {
        let back = self.parser.screen().scrollback_len();
        let mut lines = Vec::new();
        for r in 0..back {
            self.parser.screen_mut().set_scrollback(back - r);
            let row = self
                .parser
                .screen()
                .rows(0, self.cols)
                .next()
                .unwrap_or_default();
            lines.push(row.trim_end().to_owned());
        }
        self.parser.screen_mut().set_scrollback(0);
        lines.extend(self.screen_rows());
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    /// The rows that have left the screen for the scrollback, oldest first.
    pub(crate) fn scrollback_rows(&mut self) -> Vec<String> {
        let back = self.parser.screen().scrollback_len();
        let mut rows = Vec::new();
        for r in 0..back {
            self.parser.screen_mut().set_scrollback(back - r);
            rows.push(
                self.parser
                    .screen()
                    .rows(0, self.cols)
                    .next()
                    .unwrap_or_default()
                    .trim_end()
                    .to_owned(),
            );
        }
        self.parser.screen_mut().set_scrollback(0);
        rows
    }

    /// The cursor as (column, row) on the visible screen.
    pub(crate) fn cursor(&self) -> (u16, u16) {
        let (row, col) = self.parser.screen().cursor_position();
        (col, row)
    }

    pub(crate) fn cursor_hidden(&self) -> bool {
        self.parser.screen().hide_cursor()
    }

    pub(crate) fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    pub(crate) fn alternate_screen(&self) -> bool {
        self.parser.screen().alternate_screen()
    }

    pub(crate) fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }
}

/// A deterministic generator (a linear congruential one); tests need repeatable variety, not quality.
pub(crate) struct Lcg(pub(crate) u64);

impl Lcg {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next()).unwrap() % n.max(1)
    }
}
