//! The presenter: frames and committed lines in, terminal bytes out. No I/O.
//!
//! The conversation lives in the terminal's own scrollback; the UI owns only a *live region* at the bottom of the
//! text: the streaming tail, the status line, the composer. The presenter keeps what the terminal shows of that region
//! (`front`) and writes only the cells that differ. Three rules make it safe on any terminal:
//!
//! - **Rows are relative.** The region's absolute row is never known (no cursor-position query races the input
//!   reader); the presenter moves with "up n" and "down n" from where it left the cursor, which the terminal clamps
//!   at the screen's edges, and positions columns absolutely.
//! - **A frame is one synchronized update** and one write: the terminal shows the old frame or the new one.
//! - **Committed lines are final.** A line the core commits is written once above the region and never touched again;
//!   the region is erased and redrawn below it. Rows are never padded with spaces: a changed tail is erased with
//!   "erase to end of line", so a terminal that re-wraps its rows on a narrower window has no trailing blanks to wrap.

use crate::buffer::{Buffer, Cell};
use crate::esc;
use crate::style::Style;
use crate::text::Line;

/// What a screen of the UI is: how many rows of the buffer are the live region, where the caret goes and whether it
/// is a full-screen overlay (drawn on the alternate screen) rather than the inline region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The number of rows of the buffer that make the screen (inline: the live region; overlay: the whole screen).
    pub rows: u16,
    /// Where the terminal's own cursor goes (column, row of the buffer); `None` hides it.
    pub cursor: Option<(u16, u16)>,
    /// Whether this is an overlay on the alternate screen.
    pub overlay: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Main,
    Alt,
}

/// Turns frames into bytes and remembers what the terminal shows.
#[derive(Debug)]
pub struct Presenter {
    cols: u16,
    rows: u16,
    screen: Screen,
    /// The inline region as the terminal shows it; its height is the number of rows the region owns (0: none yet).
    front: Buffer,
    /// The terminal cursor's row, counted from the region's top row.
    cursor_row: u16,
    cursor_col: Option<u16>,
    cursor_shown: bool,
    /// The region must be erased and redrawn (first frame, resize).
    stale: bool,
    alt_front: Buffer,
    alt_stale: bool,
    /// Lines committed while an overlay was open: written when the inline region returns.
    held: Vec<Line>,
}

impl Presenter {
    /// A presenter for a terminal of `cols` by `rows`, which has shown nothing of ours yet.
    #[must_use]
    pub fn new(cols: u16, rows: u16) -> Presenter {
        Presenter {
            cols,
            rows,
            screen: Screen::Main,
            front: Buffer::new(cols, 0),
            cursor_row: 0,
            cursor_col: Some(0),
            cursor_shown: true,
            stale: true,
            alt_front: Buffer::new(cols, rows),
            alt_stale: true,
            held: Vec::new(),
        }
    }

    /// The terminal changed size. The next frame erases the old region from where the cursor is and redraws it;
    /// what is already in the scrollback stays as it is.
    ///
    /// The erase assumes the terminal keeps the region's rows as they were (an xterm-style resize, the model the tests
    /// check). A terminal that re-wraps long rows on a narrower window may leave rows of the old region above the new
    /// one; that is checked by hand on real terminals, not here.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        self.stale = true;
        self.alt_stale = true;
        self.alt_front = Buffer::new(cols, rows);
    }

    /// Writes `scrollback` lines above the region (they are final) and brings the terminal to `frame`, which is the
    /// first `frame.rows` rows of `buf`. Returns the bytes, or nothing when the terminal already shows this.
    pub fn present(&mut self, scrollback: &[Line], buf: &Buffer, frame: Frame) -> Vec<u8> {
        let mut draw = Vec::new();
        if self.cols == 0 || self.rows == 0 || buf.width() != self.cols {
            return draw;
        }
        if frame.overlay {
            self.held.extend_from_slice(scrollback);
            self.present_overlay(buf, &mut draw);
        } else {
            self.present_inline(scrollback, buf, frame, &mut draw);
        }
        if draw.is_empty() {
            return draw;
        }
        let mut out = Vec::with_capacity(draw.len() + 16);
        out.extend_from_slice(esc::SYNC_BEGIN);
        out.extend(draw);
        out.extend_from_slice(esc::SYNC_END);
        out
    }

    /// The bytes that end the session: the overlay closed, the cursor below the region and shown, attributes reset.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if self.screen == Screen::Alt {
            out.extend_from_slice(esc::ALT_OFF);
            self.screen = Screen::Main;
        }
        let rows = self.front.height();
        if rows > 0 {
            self.move_to_row(&mut out, rows - 1);
            out.extend_from_slice(b"\r\n");
            self.front = Buffer::new(self.cols, 0);
            self.cursor_row = 0;
        }
        out.extend_from_slice(esc::CURSOR_SHOW);
        out.extend_from_slice(esc::RESET);
        self.cursor_shown = true;
        out
    }

    fn move_to_row(&mut self, out: &mut Vec<u8>, row: u16) {
        if row < self.cursor_row {
            esc::up(out, self.cursor_row - row);
        } else {
            esc::down(out, row - self.cursor_row);
        }
        self.cursor_row = row;
    }

    fn commit_line(&self, out: &mut Vec<u8>, line: &Line) {
        let line = if line.width() > self.cols {
            line.truncated(self.cols)
        } else {
            line.clone()
        };
        let mut style = Style::DEFAULT;
        for span in line.spans() {
            if span.style() != style {
                esc::sgr(out, span.style());
                style = span.style();
            }
            out.extend_from_slice(span.text().as_bytes());
        }
        if style != Style::DEFAULT {
            out.extend_from_slice(esc::RESET);
        }
        out.extend_from_slice(b"\r\n");
    }

    fn present_inline(
        &mut self,
        scrollback: &[Line],
        buf: &Buffer,
        frame: Frame,
        draw: &mut Vec<u8>,
    ) {
        if self.screen == Screen::Alt {
            draw.extend_from_slice(esc::ALT_OFF);
            self.screen = Screen::Main;
        }
        let held = std::mem::take(&mut self.held);
        let rows = frame.rows.clamp(1, self.rows);
        if self.stale || !held.is_empty() || !scrollback.is_empty() {
            self.move_to_row(draw, 0);
            draw.push(b'\r');
            draw.extend_from_slice(esc::ERASE_BELOW);
            for line in held.iter().chain(scrollback) {
                self.commit_line(draw, line);
            }
            self.front = Buffer::new(self.cols, 0);
            self.cursor_row = 0;
            self.cursor_col = Some(0);
            self.stale = false;
        }
        let have = self.front.height();
        if rows > have {
            let last = have.max(1) - 1;
            self.move_to_row(draw, last);
            let extra = rows - 1 - last;
            for _ in 0..extra {
                draw.extend_from_slice(b"\r\n");
            }
            self.cursor_row = last + extra;
            self.cursor_col = Some(0);
            self.front.set_height(rows);
        } else if rows < have {
            self.move_to_row(draw, rows);
            draw.push(b'\r');
            draw.extend_from_slice(esc::ERASE_BELOW);
            self.cursor_col = Some(0);
            self.front.set_height(rows);
        }
        let mut cells = Vec::new();
        for y in 0..rows {
            if let Some((start, bytes)) = patch(self.front.row(y), buf.row(y)) {
                self.move_to_row(&mut cells, y);
                esc::column(&mut cells, start);
                cells.extend(bytes);
                self.cursor_col = None;
                self.front.copy_row_from(y, buf);
            }
        }
        let want = frame
            .cursor
            .map(|(x, y)| (x.min(self.cols - 1), y.min(rows - 1)));
        let (caret_x, caret_y) = want.unwrap_or((0, rows - 1));
        let changed = !cells.is_empty();
        if changed && self.cursor_shown {
            draw.extend_from_slice(esc::CURSOR_HIDE);
            self.cursor_shown = false;
        }
        draw.extend(cells);
        if self.cursor_row != caret_y || self.cursor_col != Some(caret_x) {
            self.move_to_row(draw, caret_y);
            esc::column(draw, caret_x);
            self.cursor_col = Some(caret_x);
        }
        if want.is_some() && !self.cursor_shown {
            draw.extend_from_slice(esc::CURSOR_SHOW);
            self.cursor_shown = true;
        } else if want.is_none() && self.cursor_shown {
            draw.extend_from_slice(esc::CURSOR_HIDE);
            self.cursor_shown = false;
        }
    }

    fn present_overlay(&mut self, buf: &Buffer, draw: &mut Vec<u8>) {
        if self.screen == Screen::Main {
            draw.extend_from_slice(esc::ALT_ON);
            draw.extend_from_slice(esc::CURSOR_HIDE);
            self.cursor_shown = false;
            self.screen = Screen::Alt;
            self.alt_stale = true;
        }
        if self.alt_stale {
            draw.extend_from_slice(esc::ERASE_ALL);
            self.alt_front = Buffer::new(self.cols, self.rows);
            self.alt_stale = false;
        }
        for y in 0..self.rows {
            if let Some((start, bytes)) = patch(self.alt_front.row(y), buf.row(y)) {
                esc::position(draw, y, start);
                draw.extend(bytes);
                self.alt_front.copy_row_from(y, buf);
            }
        }
    }
}

/// The bytes that turn the row `old` into the row `new`, and the column they start at; nothing when they are equal.
///
/// A wide cluster is always written whole (its head and, by position, its continuation), a continuation is never
/// written alone, and a changed tail of blanks is erased to the end of the row instead of being printed.
fn patch(old: &[Cell], new: &[Cell]) -> Option<(u16, Vec<u8>)> {
    let mut first = None;
    let mut last = 0usize;
    for (i, (before, after)) in old.iter().zip(new).enumerate() {
        if before != after {
            first.get_or_insert(i);
            last = i;
        }
    }
    let mut start = first?;
    if new.get(start).is_some_and(|cell| cell.width() == 0) {
        start = start.saturating_sub(1);
    }
    if new.get(last).is_some_and(|cell| cell.width() == 2) {
        last += 1;
    }
    let trail = new
        .iter()
        .rposition(|cell| !cell.is_blank())
        .map_or(0, |i| i + 1);
    let erase_tail = last + 1 > trail && trail < new.len();
    let end = if last + 1 > trail {
        trail.max(start)
    } else {
        last + 1
    };
    let mut out = Vec::new();
    let mut style = Style::DEFAULT;
    for (i, cell) in new.iter().enumerate().take(end).skip(start) {
        if cell.width() == 0 {
            continue;
        }
        if cell.style() != style {
            esc::sgr(&mut out, cell.style());
            style = cell.style();
        }
        cell.push_utf8(&mut out);
        if cell.needs_resync() {
            esc::column(
                &mut out,
                u16::try_from(i + usize::from(cell.width())).unwrap_or(u16::MAX),
            );
        }
    }
    if style != Style::DEFAULT {
        out.extend_from_slice(esc::RESET);
    }
    if erase_tail {
        out.extend_from_slice(esc::ERASE_LINE_END);
    }
    Some((u16::try_from(start).unwrap_or(u16::MAX), out))
}
