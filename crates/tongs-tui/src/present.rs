use std::mem;

use crate::buffer::Buffer;
use crate::esc;
use crate::style::{Color, Style};
use crate::text::Line;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub rows: u16,
    pub cursor: Option<(u16, u16)>,
    pub overlay: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Visibility {
    Shown,
    Hidden,
}

#[derive(Debug)]
enum Screen {
    Main {
        region: Region,
        cursor: Visibility,
    },
    Alt {
        under: Region,
        painted: Painted,
        held: Vec<Line>,
    },
}

impl Default for Screen {
    fn default() -> Screen {
        Screen::Main {
            region: Region::Stale { rows: 0, row: 0 },
            cursor: Visibility::Shown,
        }
    }
}

#[derive(Debug)]
enum Region {
    Empty,
    Shown(Shown),
    Stale { rows: u16, row: u16 },
}

#[derive(Debug)]
struct Shown {
    front: Buffer,
    row: u16,
    col: Option<u16>,
}

fn move_rows(out: &mut Vec<u8>, from: u16, to: u16) {
    if to < from {
        esc::up(out, from - to);
    } else {
        esc::down(out, to - from);
    }
}

impl Shown {
    fn none(cols: u16) -> Shown {
        Shown {
            front: Buffer::new(cols, 0),
            row: 0,
            col: Some(0),
        }
    }

    fn move_to_row(&mut self, out: &mut Vec<u8>, row: u16) {
        move_rows(out, self.row, row);
        self.row = row;
    }
}

impl Region {
    fn row(&self) -> u16 {
        match self {
            Region::Empty => 0,
            Region::Shown(shown) => shown.row,
            Region::Stale { row, .. } => *row,
        }
    }

    fn resized(self) -> Region {
        match self {
            Region::Empty => Region::Stale { rows: 0, row: 0 },
            Region::Shown(shown) => Region::Stale {
                rows: shown.front.height(),
                row: shown.row,
            },
            stale @ Region::Stale { .. } => stale,
        }
    }
}

#[derive(Debug)]
enum Painted {
    Stale,
    Shown(Buffer),
}

#[derive(Debug)]
pub struct Presenter {
    cols: u16,
    rows: u16,
    root: String,
    screen: Screen,
}

impl Presenter {
    #[must_use]
    pub fn new(cols: u16, rows: u16) -> Presenter {
        Presenter {
            cols,
            rows,
            root: String::new(),
            screen: Screen::default(),
        }
    }

    pub fn work_folder(&mut self, root: &str) {
        root.clone_into(&mut self.root);
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        self.screen = match mem::take(&mut self.screen) {
            Screen::Main { region, cursor } => Screen::Main {
                region: region.resized(),
                cursor,
            },
            Screen::Alt { under, held, .. } => Screen::Alt {
                under: under.resized(),
                painted: Painted::Stale,
                held,
            },
        };
    }

    pub fn present(&mut self, scrollback: &[Line], buf: &Buffer, frame: Frame) -> Vec<u8> {
        if self.cols == 0 || self.rows == 0 || buf.width() != self.cols {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(esc::SYNC_BEGIN);
        let screen = mem::take(&mut self.screen);
        self.screen = if frame.overlay {
            self.overlaid(screen, scrollback, buf, &mut out)
        } else {
            self.inlined(screen, scrollback, buf, frame, &mut out)
        };
        if out.len() == esc::SYNC_BEGIN.len() {
            return Vec::new();
        }
        out.extend_from_slice(esc::SYNC_END);
        out
    }

    pub fn suspend(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.screen = match mem::take(&mut self.screen) {
            Screen::Main { region, .. } => {
                match &region {
                    Region::Empty => {}
                    Region::Shown(_) | Region::Stale { .. } => {
                        move_rows(&mut out, region.row(), 0);
                        out.push(b'\r');
                        out.extend_from_slice(esc::ERASE_BELOW);
                        out.extend_from_slice(esc::CURSOR_SHOW);
                    }
                }
                Screen::Main {
                    region: Region::Empty,
                    cursor: Visibility::Shown,
                }
            }
            alt @ Screen::Alt { .. } => alt,
        };
        out
    }

    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let (region, held) = match mem::take(&mut self.screen) {
            Screen::Alt { under, held, .. } => {
                out.extend_from_slice(esc::ALT_OFF);
                (under, held)
            }
            Screen::Main { region, .. } => (region, Vec::new()),
        };
        let region = self.ended(region, &held, &mut out);
        out.extend_from_slice(esc::CURSOR_SHOW);
        out.extend_from_slice(esc::RESET);
        self.screen = Screen::Main {
            region,
            cursor: Visibility::Shown,
        };
        out
    }

    fn ended(&self, region: Region, held: &[Line], out: &mut Vec<u8>) -> Region {
        if !held.is_empty() {
            move_rows(out, region.row(), 0);
            out.push(b'\r');
            out.extend_from_slice(esc::ERASE_BELOW);
            for line in held {
                self.commit_line(out, line);
            }
            return Region::Empty;
        }
        match region {
            Region::Empty => Region::Empty,
            Region::Shown(mut shown) => {
                if let Some(last) = shown.front.height().checked_sub(1) {
                    shown.move_to_row(out, last);
                    out.extend_from_slice(b"\r\n");
                }
                Region::Empty
            }
            Region::Stale { rows, row } => {
                if let Some(last) = rows.checked_sub(1) {
                    move_rows(out, row, last);
                    out.extend_from_slice(b"\r\n");
                }
                Region::Stale { rows: 0, row: 0 }
            }
        }
    }

    fn commit_line(&self, out: &mut Vec<u8>, line: &Line) {
        let truncated;
        let line = if line.width() > self.cols {
            truncated = line.truncated(self.cols);
            &truncated
        } else {
            line
        };
        let mut style = Style::DEFAULT;
        let mut active_href: Option<&str> = None;
        for span in line.spans() {
            if span.href() != active_href {
                if active_href.is_some() {
                    esc::osc8_close(out);
                }
                if let Some(url) = span.href() {
                    esc::osc8_open(out, url, &self.root);
                }
                active_href = span.href();
            }
            if span.style() != style {
                esc::sgr(out, span.style());
                style = span.style();
            }
            out.extend_from_slice(span.text().as_bytes());
        }
        if active_href.is_some() {
            esc::osc8_close(out);
        }
        let fill = line.fill();
        if fill != Color::Default && line.width() < self.cols {
            let fill_style = Style::DEFAULT.bg(fill);
            if style != fill_style {
                esc::sgr(out, fill_style);
                style = fill_style;
            }
            out.extend_from_slice(esc::ERASE_LINE_END);
        }
        if style != Style::DEFAULT {
            out.extend_from_slice(esc::RESET);
        }
        out.extend_from_slice(b"\r\n");
    }

    fn inlined(
        &self,
        screen: Screen,
        scrollback: &[Line],
        buf: &Buffer,
        frame: Frame,
        draw: &mut Vec<u8>,
    ) -> Screen {
        let (region, mut cursor, held) = match screen {
            Screen::Alt { under, held, .. } => {
                draw.extend_from_slice(esc::ALT_OFF);
                (under, Visibility::Hidden, held)
            }
            Screen::Main { region, cursor } => (region, cursor, Vec::new()),
        };
        let rows = frame.rows.clamp(1, self.rows);
        let writing = !held.is_empty() || !scrollback.is_empty();
        let from = region.row();
        let mut shown = match region {
            Region::Shown(shown) if !writing => shown,
            Region::Empty if !writing => Shown::none(self.cols),
            Region::Shown(_) | Region::Empty | Region::Stale { .. } => {
                move_rows(draw, from, 0);
                draw.push(b'\r');
                draw.extend_from_slice(esc::ERASE_BELOW);
                for line in held.iter().chain(scrollback) {
                    self.commit_line(draw, line);
                }
                Shown::none(self.cols)
            }
        };
        let have = shown.front.height();
        if rows > have {
            let last = have.max(1) - 1;
            shown.move_to_row(draw, last);
            let extra = rows - 1 - last;
            for _ in 0..extra {
                draw.extend_from_slice(b"\r\n");
            }
            shown.row = last + extra;
            shown.col = Some(0);
            shown.front.set_height(rows);
        } else if rows < have {
            shown.move_to_row(draw, rows);
            draw.push(b'\r');
            draw.extend_from_slice(esc::ERASE_BELOW);
            shown.col = Some(0);
            shown.front.set_height(rows);
        }
        let mut cells = Vec::new();
        for y in 0..rows {
            if let Some(span) = diff_span(&shown.front, buf, y) {
                shown.move_to_row(&mut cells, y);
                esc::column(&mut cells, span.start);
                write_patch(buf, y, span, &self.root, &mut cells);
                shown.col = None;
                shown.front.copy_row_from(y, buf);
            }
        }
        let want = frame
            .cursor
            .map(|(x, y)| (x.min(self.cols - 1), y.min(rows - 1)));
        let (caret_x, caret_y) = want.unwrap_or((0, rows - 1));
        let changed = !cells.is_empty();
        if changed && cursor == Visibility::Shown {
            draw.extend_from_slice(esc::CURSOR_HIDE);
            cursor = Visibility::Hidden;
        }
        draw.extend(cells);
        if shown.row != caret_y || shown.col != Some(caret_x) {
            shown.move_to_row(draw, caret_y);
            esc::column(draw, caret_x);
            shown.col = Some(caret_x);
        }
        match (want.is_some(), cursor) {
            (true, Visibility::Hidden) => {
                draw.extend_from_slice(esc::CURSOR_SHOW);
                cursor = Visibility::Shown;
            }
            (false, Visibility::Shown) => {
                draw.extend_from_slice(esc::CURSOR_HIDE);
                cursor = Visibility::Hidden;
            }
            (true, Visibility::Shown) | (false, Visibility::Hidden) => {}
        }
        Screen::Main {
            region: Region::Shown(shown),
            cursor,
        }
    }

    fn overlaid(
        &self,
        screen: Screen,
        scrollback: &[Line],
        buf: &Buffer,
        draw: &mut Vec<u8>,
    ) -> Screen {
        let (under, painted, mut held) = match screen {
            Screen::Main { region, .. } => {
                draw.extend_from_slice(esc::ALT_ON);
                draw.extend_from_slice(esc::CURSOR_HIDE);
                (region, Painted::Stale, Vec::new())
            }
            Screen::Alt {
                under,
                painted,
                held,
            } => (under, painted, held),
        };
        held.extend_from_slice(scrollback);
        let mut front = match painted {
            Painted::Stale => {
                draw.extend_from_slice(esc::ERASE_ALL);
                Buffer::new(self.cols, self.rows)
            }
            Painted::Shown(front) => front,
        };
        for y in 0..self.rows {
            if let Some(span) = diff_span(&front, buf, y) {
                esc::position(draw, y, span.start);
                write_patch(buf, y, span, &self.root, draw);
                front.copy_row_from(y, buf);
            }
        }
        Screen::Alt {
            under,
            painted: Painted::Shown(front),
            held,
        }
    }
}

#[derive(Clone, Copy)]
struct DiffSpan {
    start: u16,
    end: usize,
    erase_tail: bool,
}

fn diff_span(old_buf: &Buffer, new_buf: &Buffer, y: u16) -> Option<DiffSpan> {
    let old = old_buf.row(y);
    let new = new_buf.row(y);
    let check_links = old_buf.has_links() || new_buf.has_links();
    let mut first = None;
    let mut last = 0usize;
    for (i, (before, after)) in old.iter().zip(new).enumerate() {
        let same = if check_links {
            before.same_visual(after) && old_buf.link_of(before) == new_buf.link_of(after)
        } else {
            before == after
        };
        if !same {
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
    Some(DiffSpan {
        start: u16::try_from(start).unwrap_or(u16::MAX),
        end,
        erase_tail,
    })
}

fn write_patch(new_buf: &Buffer, y: u16, span: DiffSpan, root: &str, out: &mut Vec<u8>) {
    let new = new_buf.row(y);
    let start = usize::from(span.start);
    let mut style = Style::DEFAULT;
    let mut active_href: Option<&str> = None;
    for (i, cell) in new.iter().enumerate().take(span.end).skip(start) {
        if cell.width() == 0 {
            continue;
        }
        let href = new_buf.link_of(cell);
        if href != active_href {
            if active_href.is_some() {
                esc::osc8_close(out);
            }
            if let Some(url) = href {
                esc::osc8_open(out, url, root);
            }
            active_href = href;
        }
        if cell.style() != style {
            esc::sgr(out, cell.style());
            style = cell.style();
        }
        cell.push_utf8(out);
        if cell.needs_resync() {
            esc::column(
                out,
                u16::try_from(i + usize::from(cell.width())).unwrap_or(u16::MAX),
            );
        }
    }
    if active_href.is_some() {
        esc::osc8_close(out);
    }
    if style != Style::DEFAULT {
        out.extend_from_slice(esc::RESET);
    }
    if span.erase_tail {
        out.extend_from_slice(esc::ERASE_LINE_END);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(rows: u16, overlay: bool) -> Frame {
        Frame {
            rows,
            cursor: Some((0, 0)),
            overlay,
        }
    }

    fn drawn(text: &str) -> Buffer {
        let mut buf = Buffer::new(10, 4);
        buf.put_str(0, 0, text, Style::DEFAULT, 10);
        buf
    }

    fn contains(bytes: &[u8], needle: &[u8]) -> bool {
        bytes.windows(needle.len()).any(|window| window == needle)
    }

    #[test]
    fn a_resize_makes_every_region_stale_and_keeps_where_its_rows_end_and_the_cursor_is() {
        assert!(
            matches!(Region::Empty.resized(), Region::Stale { rows: 0, row: 0 }),
            "nothing of ours on the screen is still nothing, to be drawn from the cursor"
        );
        let mut shown = Shown::none(10);
        shown.front.set_height(3);
        shown.row = 2;
        assert!(
            matches!(
                Region::Shown(shown).resized(),
                Region::Stale { rows: 3, row: 2 }
            ),
            "a region on the screen is not to be trusted, but its rows and the cursor in them are where the erase starts"
        );
        assert!(
            matches!(
                Region::Stale { rows: 3, row: 1 }.resized(),
                Region::Stale { rows: 3, row: 1 }
            ),
            "a second resize changes nothing"
        );
    }

    fn agrees(pres: &Presenter, seen: &mut esc::Surface, bytes: &[u8], what: &str) {
        *seen = seen.after(bytes);
        let believed = match &pres.screen {
            Screen::Alt { .. } => esc::Surface::Alternate,
            Screen::Main { .. } => esc::Surface::Main,
        };
        assert_eq!(
            *seen, believed,
            "{what}: the bytes say what the presenter believes"
        );
    }

    #[test]
    fn the_screen_a_host_reads_from_the_bytes_is_the_one_the_presenter_believes() {
        let mut pres = Presenter::new(10, 4);
        let mut seen = esc::Surface::default();
        let held = [Line::styled("held", Style::DEFAULT)];
        let bytes = pres.present(&[], &drawn("live"), frame(1, false));
        agrees(&pres, &mut seen, &bytes, "the first inline frame");
        let bytes = pres.present(&[], &drawn("tree"), frame(4, true));
        agrees(&pres, &mut seen, &bytes, "an overlay opens");
        let bytes = pres.present(&held, &drawn("tree2"), frame(4, true));
        agrees(&pres, &mut seen, &bytes, "a frame under the overlay");
        let bytes = pres.present(&[], &drawn("live"), frame(1, false));
        agrees(&pres, &mut seen, &bytes, "the inline region returns");
        let bytes = pres.present(&[], &drawn("tree"), frame(4, true));
        agrees(&pres, &mut seen, &bytes, "an overlay again");
        assert_eq!(seen, esc::Surface::Alternate, "the overlay is up");
        let bytes = pres.finish();
        agrees(
            &pres,
            &mut seen,
            &bytes,
            "the session ends under an overlay",
        );
        assert_eq!(seen, esc::Surface::Main, "and leaves it");
    }

    #[test]
    fn the_lines_committed_under_an_overlay_belong_to_it_and_leave_when_the_region_returns() {
        let mut pres = Presenter::new(10, 4);
        let held = [Line::styled("held", Style::DEFAULT)];
        pres.present(&[], &drawn("live"), frame(1, false));
        pres.present(&held, &drawn("tree"), frame(4, true));
        pres.present(&held, &drawn("tree"), frame(4, true));
        assert!(
            matches!(&pres.screen, Screen::Alt { held, .. } if held.len() == 2),
            "each frame under the overlay adds its lines: {:?}",
            pres.screen
        );
        let back = pres.present(&[], &drawn("live"), frame(1, false));
        assert_eq!(
            back.windows(4).filter(|window| *window == b"held").count(),
            2,
            "the inline region writes them, once each, when it returns"
        );
        assert!(
            matches!(
                &pres.screen,
                Screen::Main {
                    region: Region::Shown(_),
                    cursor: Visibility::Shown
                }
            ),
            "and the screen is the main one with the region on it: {:?}",
            pres.screen
        );
    }

    #[test]
    fn the_overlay_hides_the_cursor_and_the_region_shows_it_again_only_when_a_caret_asks() {
        let mut pres = Presenter::new(10, 4);
        pres.present(&[], &drawn("live"), frame(1, false));
        pres.present(&[], &drawn("tree"), frame(4, true));
        let back = pres.present(&[], &drawn("live"), frame(1, false));
        assert!(
            contains(&back, esc::CURSOR_SHOW),
            "the overlay hid the cursor, so a frame with a caret shows it: {back:?}"
        );
        pres.present(&[], &drawn("tree"), frame(4, true));
        let none = pres.present(
            &[],
            &drawn("live"),
            Frame {
                rows: 1,
                cursor: None,
                overlay: false,
            },
        );
        assert!(
            !contains(&none, esc::CURSOR_SHOW) && !contains(&none, esc::CURSOR_HIDE),
            "a frame with no caret leaves it hidden without saying so again: {none:?}"
        );
        assert!(
            matches!(
                &pres.screen,
                Screen::Main {
                    cursor: Visibility::Hidden,
                    ..
                }
            ),
            "and the screen is the main one with the cursor hidden: {:?}",
            pres.screen
        );
    }

    #[test]
    fn the_alternate_screen_is_erased_when_the_overlay_opens_and_when_the_terminal_changes_size() {
        let mut pres = Presenter::new(10, 4);
        pres.present(&[], &drawn("live"), frame(1, false));
        let open = pres.present(&[], &drawn("tree"), frame(4, true));
        assert!(
            contains(&open, esc::ALT_ON) && contains(&open, esc::ERASE_ALL),
            "an overlay enters the alternate screen and clears it: {open:?}"
        );
        let same = pres.present(&[], &drawn("tree!"), frame(4, true));
        assert!(
            !contains(&same, esc::ERASE_ALL) && !contains(&same, esc::ALT_ON),
            "the next frame writes only what changed: {same:?}"
        );
        pres.resize(10, 5);
        let wider = Buffer::new(10, 5);
        let resized = pres.present(&[], &wider, frame(5, true));
        assert!(
            contains(&resized, esc::ERASE_ALL) && !contains(&resized, esc::ALT_ON),
            "a resize under the overlay clears the alternate screen once, and the screen stays the alternate one: {resized:?}"
        );
    }

    #[test]
    fn ending_leaves_nothing_to_erase_unless_the_region_was_stale() {
        let mut fresh = Presenter::new(10, 4);
        assert!(
            contains(
                &fresh.present(&[], &drawn("a"), frame(1, false)),
                esc::ERASE_BELOW
            ),
            "the first frame erases below the cursor, wherever the shell left it"
        );
        fresh.finish();
        assert!(
            matches!(
                fresh.screen,
                Screen::Main {
                    region: Region::Empty,
                    ..
                }
            ),
            "a session that drew a region ends with none: {:?}",
            fresh.screen
        );
        assert!(
            !contains(
                &fresh.present(&[], &drawn("b"), frame(1, false)),
                esc::ERASE_BELOW
            ),
            "a frame after the end starts at the cursor, which is already below the old region"
        );
        let mut resized = Presenter::new(10, 4);
        resized.present(&[], &drawn("a"), frame(2, false));
        resized.resize(12, 4);
        resized.finish();
        assert!(
            matches!(
                resized.screen,
                Screen::Main {
                    region: Region::Stale { rows: 0, row: 0 },
                    ..
                }
            ),
            "ending over a stale region leaves it stale: {:?}",
            resized.screen
        );
        let mut never = Presenter::new(10, 4);
        let end = never.finish();
        assert!(
            !contains(&end, b"\r\n"),
            "a session that drew nothing writes no line break: {end:?}"
        );
    }

    #[test]
    fn a_resize_and_the_first_frame_in_either_order_both_erase_below_the_cursor() {
        let mut resized_first = Presenter::new(10, 4);
        resized_first.resize(12, 5);
        let wide = Buffer::new(12, 5);
        let bytes = resized_first.present(&[], &wide, frame(1, false));
        assert!(
            contains(&bytes, esc::ERASE_BELOW),
            "resize then the first frame: nothing of ours is drawn yet, so it erases from the cursor and draws: {bytes:?}"
        );
        let mut frame_first = Presenter::new(10, 4);
        frame_first.present(&[], &drawn("a"), frame(2, false));
        frame_first.resize(12, 5);
        let bytes = frame_first.present(&[], &wide, frame(1, false));
        assert!(
            contains(&bytes, esc::ERASE_BELOW),
            "the first frame then a resize: the old region is erased from where the cursor is: {bytes:?}"
        );
    }

    #[test]
    fn lines_held_under_an_overlay_come_before_the_lines_of_the_frame_that_closes_it() {
        let mut pres = Presenter::new(10, 4);
        pres.present(&[], &drawn("live"), frame(1, false));
        pres.present(
            &[Line::styled("held", Style::DEFAULT)],
            &drawn("tree"),
            frame(4, true),
        );
        let back = pres.present(
            &[Line::styled("fresh", Style::DEFAULT)],
            &drawn("live"),
            frame(1, false),
        );
        let text = String::from_utf8_lossy(&back).into_owned();
        assert!(
            matches!((text.find("held"), text.find("fresh")), (Some(held), Some(fresh)) if held < fresh),
            "the line that arrived first is written first: {text:?}"
        );
    }

    #[test]
    fn a_presenter_that_ended_can_be_resized_and_can_open_an_overlay_again() {
        let mut pres = Presenter::new(10, 4);
        pres.present(&[], &drawn("live"), frame(1, false));
        pres.finish();
        pres.resize(12, 5);
        assert!(
            matches!(
                pres.screen,
                Screen::Main {
                    region: Region::Stale { rows: 0, row: 0 },
                    ..
                }
            ),
            "ended then resized: nothing of ours is drawn, to be drawn from the cursor: {:?}",
            pres.screen
        );
        let tree = Buffer::new(12, 5);
        let open = pres.present(&[], &tree, frame(5, true));
        assert!(
            contains(&open, esc::ALT_ON),
            "and an overlay opens the alternate screen: {open:?}"
        );
        pres.present(&[], &tree, frame(1, false));
        assert!(
            matches!(
                &pres.screen,
                Screen::Main {
                    region: Region::Shown(_),
                    ..
                }
            ),
            "and the region returns: {:?}",
            pres.screen
        );
    }

    #[test]
    fn ending_under_an_overlay_writes_what_was_held_and_leaves_no_region() {
        let mut pres = Presenter::new(10, 4);
        pres.present(&[], &drawn("live"), frame(2, false));
        pres.present(
            &[Line::styled("held", Style::DEFAULT)],
            &drawn("tree"),
            frame(4, true),
        );
        let end = pres.finish();
        assert!(
            contains(&end, esc::ALT_OFF) && contains(&end, b"held\r\n"),
            "the alternate screen is left and the held line written: {end:?}"
        );
        assert!(
            matches!(
                pres.screen,
                Screen::Main {
                    region: Region::Empty,
                    cursor: Visibility::Shown
                }
            ),
            "the lines took the region's place: {:?}",
            pres.screen
        );
    }

    #[test]
    fn osc8_links_emit_open_and_close_in_scrollback_and_live_diff() {
        let mut pres = Presenter::new(24, 4);
        let mut committed = Line::new();
        committed.push_link("docs", Style::DEFAULT, "https://example.com/docs");
        let mut live = Buffer::new(24, 4);
        let mut live_line = Line::new();
        live_line.push_link("site", Style::DEFAULT, "https://example.com/a");
        live.put_line(0, 0, &live_line, 24);
        let first = pres.present(&[committed], &live, frame(1, false));
        assert!(
            contains(
                &first,
                b"\x1b]8;id=5c8888db;https://example.com/docs\x1b\\docs\x1b]8;;\x1b\\"
            ),
            "committed line wraps link in OSC 8 open and close"
        );
        assert!(
            contains(
                &first,
                b"\x1b]8;id=176574f;https://example.com/a\x1b\\site\x1b]8;;\x1b\\"
            ),
            "live buffer wraps link in OSC 8 open and close"
        );
        let mut updated = Buffer::new(24, 4);
        let mut line2 = Line::new();
        line2.push_link("site", Style::DEFAULT, "https://example.com/b");
        updated.put_line(0, 0, &line2, 24);
        let second = pres.present(&[], &updated, frame(1, false));
        assert!(
            contains(
                &second,
                b"\x1b]8;id=27658e2;https://example.com/b\x1b\\site\x1b]8;;\x1b\\"
            ),
            "changing href alone must trigger a row patch: {second:?}"
        );
    }

    #[test]
    fn a_file_in_the_work_folder_is_written_from_its_root_and_has_no_link_while_the_root_is_unknown()
     {
        let mut line = Line::new();
        line.push(
            crate::text::Span::new("a.md", Style::DEFAULT)
                .with_arc_href(crate::link::target("docs/a.md:3")),
        );
        let written = |root: &str| {
            let mut pres = Presenter::new(20, 5);
            pres.work_folder(root);
            let mut screen = Buffer::new(20, 5);
            screen.put_line(0, 0, &line, 20);
            let bytes = pres.present(std::slice::from_ref(&line), &screen, frame(1, false));
            String::from_utf8(bytes).unwrap()
        };
        let opened = "\x1b]8;id=478ddc36;file:///work/tongs/docs/a.md#L3\x1b\\a.md\x1b]8;;\x1b\\";
        assert_eq!(
            written("/work/tongs").matches(opened).count(),
            2,
            "in the scrollback and in the live rows: {:?}",
            written("/work/tongs")
        );
        assert!(!written("").contains(";file:"), "{:?}", written(""));
    }

    #[test]
    fn row_tint_fills_scrollback_tail_via_bce_without_erasing_full_width_lines() {
        use crate::style::{Depth, Palette, Role, Theme, Tint};

        let palette = Palette::new(Theme::Dark, Depth::TrueColor);
        let short = Line::styled("hi", palette.on(Role::Text, Tint::Code))
            .with_row_tint(Tint::Code, palette);
        let exact = Line::styled("12345678", palette.on(Role::Text, Tint::Code))
            .with_row_tint(Tint::Code, palette);
        let mut pres = Presenter::new(8, 4);
        let live = Buffer::new(8, 4);
        let bytes = pres.present(&[short, exact], &live, frame(1, false));
        let mut parser = vt100::Parser::new(
            std::num::NonZero::new(4).expect("non-zero"),
            std::num::NonZero::new(8).expect("non-zero"),
            0,
        );
        parser.process(&bytes);
        let screen = parser.screen();
        let Color::Rgb(r, g, b) = palette.tint(Tint::Code) else {
            panic!("TrueColor palette must resolve Tint::Code to RGB");
        };
        assert_eq!(
            screen.cell(0, 7).expect("cell").bgcolor(),
            vt100::Color::Rgb(r, g, b),
            "short committed row must paint its tail with BCE"
        );
        assert_eq!(
            screen.cell(1, 7).expect("cell").contents(),
            "8",
            "full-width committed row must not erase its final column"
        );
        assert_eq!(
            screen.cell(2, 0).expect("cell").bgcolor(),
            vt100::Color::Default,
            "following row must reset background cleanly"
        );
    }
}
