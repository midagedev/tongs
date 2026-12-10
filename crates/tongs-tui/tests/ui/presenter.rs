//! The presenter against a terminal emulator: what the bytes draw is checked on the emulator's screen and
//! scrollback, never by reading the bytes.

use super::scenes::{self, Script};
use super::support::{Lcg, Term};
use tongs_tui::{
    Buffer, Config, Depth, Frame, Keys, Line, Motion, Palette, Presenter, Role, Stop, Style, Theme,
    Ui, UiEvent,
};

const ALPHABET: &[&str] = &[
    "a",
    "b",
    " ",
    "한",
    "글",
    "あ",
    "漢",
    "e\u{301}",
    "ß",
    "x",
    "😀",
    "i",
    "…",
    "\u{1112}\u{1161}\u{11ab}",
];

fn random_text(g: &mut Lcg, graphemes: usize) -> String {
    (0..=g.below(graphemes))
        .map(|_| ALPHABET[g.below(ALPHABET.len())])
        .collect()
}

/// A terminal, a presenter and the history the test expects the terminal to hold.
struct Rig {
    term: Term,
    pres: Presenter,
    cols: u16,
    rows: u16,
    committed: Vec<String>,
    region: Vec<String>,
    caret: Option<(u16, u16)>,
}

impl Rig {
    fn new(cols: u16, rows: u16) -> Rig {
        Rig {
            term: Term::new(cols, rows),
            pres: Presenter::new(cols, rows),
            cols,
            rows,
            committed: Vec::new(),
            region: Vec::new(),
            caret: None,
        }
    }

    /// Draws `region` (one string per row) with `commit` written above it, and feeds the bytes to the terminal.
    fn show(&mut self, commit: &[&str], region: &[String], caret: Option<(u16, u16)>) -> Vec<u8> {
        let mut buf = Buffer::new(self.cols, self.rows);
        let mut expected = Vec::new();
        for (y, text) in region.iter().enumerate() {
            buf.put_str(
                0,
                u16::try_from(y).unwrap(),
                text,
                Style::DEFAULT,
                self.cols,
            );
            expected.push(buf.row_text(u16::try_from(y).unwrap()));
        }
        let lines: Vec<Line> = commit
            .iter()
            .map(|text| Line::styled(text, Style::DEFAULT))
            .collect();
        // A committed line wider than the terminal is cut with an ellipsis by the presenter, never wrapped.
        self.committed.extend(
            lines
                .iter()
                .map(|line| line.truncated(self.cols).plain().trim_end().to_owned()),
        );
        let frame = Frame {
            rows: u16::try_from(region.len()).unwrap(),
            cursor: caret,
            overlay: false,
        };
        let bytes = self.pres.present(&lines, &buf, frame);
        self.term.feed(&bytes);
        self.region = expected;
        self.caret = caret;
        bytes
    }

    fn expected_lines(&self) -> Vec<String> {
        let mut lines = self.committed.clone();
        lines.extend(self.region.iter().cloned());
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    fn assert_matches(&mut self, context: &str) {
        let want = self.expected_lines();
        let got = self.term.all_lines();
        assert_eq!(
            got, want,
            "scrollback + screen differ from committed lines + live region ({context})"
        );
        if let Some((cx, cy)) = self.caret {
            let (col, row) = self.term.cursor();
            assert_eq!(
                col, cx,
                "the terminal's cursor column must be the caret's ({context})"
            );
            let screen = self.term.screen_rows();
            assert_eq!(
                screen.get(usize::from(row)),
                self.region.get(usize::from(cy)),
                "the cursor must sit on the caret's region row ({context})"
            );
            assert!(
                !self.term.cursor_hidden(),
                "the cursor is shown while there is a caret ({context})"
            );
        }
    }
}

fn caret_for(buf_rows: &[String], g: &mut Lcg, cols: u16) -> Option<(u16, u16)> {
    if g.below(5) == 0 {
        return None;
    }
    let y = g.below(buf_rows.len());
    let mut buf = Buffer::new(cols, 1);
    buf.put_str(0, 0, buf_rows.get(y)?, Style::DEFAULT, cols);
    let heads: Vec<u16> = (0..cols)
        .filter(|x| buf.cell(*x, 0).is_some_and(|c| c.width() != 0))
        .collect();
    let x = heads[g.below(heads.len())];
    Some((x, u16::try_from(y).unwrap()))
}

#[test]
fn fuzz_inline_region_matches_the_buffer_at_odd_widths() {
    // Odd and small widths put a wide cluster on the last column; commits and height changes are interleaved.
    for cols in [9u16, 11, 20] {
        for seed in 0..120u64 {
            let mut g = Lcg(seed * 7919 + u64::from(cols));
            let mut rig = Rig::new(cols, 8);
            for step in 0..10 {
                let rows = g.below(4) + 1;
                let region: Vec<String> = (0..rows)
                    .map(|_| random_text(&mut g, usize::from(cols)))
                    .collect();
                let commits: Vec<String> = if g.below(3) == 0 {
                    vec![random_text(&mut g, 6)]
                } else {
                    Vec::new()
                };
                let commit_refs: Vec<&str> = commits.iter().map(String::as_str).collect();
                let caret = caret_for(&region, &mut g, cols);
                rig.show(&commit_refs, &region, caret);
                rig.assert_matches(&format!("cols {cols} seed {seed} step {step}"));
            }
        }
    }
}

#[test]
fn wide_syllable_on_the_last_column_is_dropped_whole() {
    let mut rig = Rig::new(5, 4);
    rig.show(&[], &["abcd한".to_owned()], Some((0, 0)));
    assert_eq!(
        rig.term.screen_rows().first().map(String::as_str),
        Some("abcd"),
        "the fifth column cannot hold half a syllable"
    );
    rig.assert_matches("edge");
    rig.show(&[], &["abc한글".to_owned()], Some((4, 0)));
    assert_eq!(
        rig.term.screen_rows().first().map(String::as_str),
        Some("abc한"),
        "a syllable ending exactly at the edge is drawn"
    );
    rig.assert_matches("edge fits");
}

#[test]
fn committed_lines_are_final_and_land_in_scrollback_in_order() {
    let mut rig = Rig::new(12, 5);
    for i in 0..9 {
        let line = format!("line {i}");
        rig.show(
            &[line.as_str()],
            &["live".to_owned(), format!("tail {i}")],
            Some((2, 1)),
        );
        rig.assert_matches("commit");
    }
    let all = rig.term.all_lines();
    assert_eq!(
        all.iter().filter(|l| l.starts_with("line ")).count(),
        9,
        "every committed line appears exactly once: {all:?}"
    );
    assert_eq!(
        all.iter().filter(|l| l.starts_with("tail ")).count(),
        1,
        "only the last live tail remains: {all:?}"
    );
}

#[test]
fn a_full_width_committed_line_takes_one_row() {
    let mut rig = Rig::new(6, 4);
    rig.show(&["abcdef", "한글한"], &["x".to_owned()], None);
    rig.assert_matches("exact width");
    assert_eq!(
        rig.term.all_lines(),
        ["abcdef", "한글한", "x"],
        "a line exactly as wide as the terminal must not wrap twice"
    );
}

#[test]
fn nothing_changed_writes_nothing() {
    let mut rig = Rig::new(10, 4);
    rig.show(
        &["hello"],
        &["live".to_owned(), "> ".to_owned()],
        Some((2, 1)),
    );
    let again = rig.show(&[], &["live".to_owned(), "> ".to_owned()], Some((2, 1)));
    assert!(
        again.is_empty(),
        "an identical frame must produce no bytes, got {again:?}"
    );
}

#[test]
fn a_typed_character_writes_only_that_cell() {
    let mut rig = Rig::new(40, 4);
    rig.show(&[], &["status".to_owned(), "> ".to_owned()], Some((2, 1)));
    let bytes = rig.show(&[], &["status".to_owned(), "> a".to_owned()], Some((3, 1)));
    assert!(
        bytes.len() < 60,
        "one typed character is a few bytes, not a repaint: {} bytes {:?}",
        bytes.len(),
        String::from_utf8_lossy(&bytes)
    );
    rig.assert_matches("typed");
}

#[test]
fn resize_keeps_scrollback_and_redraws_the_region_once() {
    for (name, cols, rows) in [
        ("narrower", 12u16, 10u16),
        ("wider", 30, 10),
        ("shorter", 20, 7),
        ("taller", 20, 14),
        ("both", 14, 8),
    ] {
        let mut rig = Rig::new(20, 10);
        for i in 0..6 {
            let line = format!("c{i}");
            rig.show(
                &[line.as_str()],
                &["live a".to_owned(), "live b".to_owned(), "> ".to_owned()],
                Some((2, 2)),
            );
        }
        rig.term.resize(cols, rows);
        rig.pres.resize(cols, rows);
        rig.cols = cols;
        rig.rows = rows;
        rig.show(
            &[],
            &["live a".to_owned(), "live b".to_owned(), "> ".to_owned()],
            Some((2, 2)),
        );
        rig.assert_matches(name);
        let all = rig.term.all_lines();
        assert_eq!(
            all.iter().filter(|l| *l == "live a").count(),
            1,
            "the live region appears once after a {name} resize: {all:?}"
        );
        assert_eq!(
            all.iter().filter(|l| l.starts_with('c')).count(),
            6,
            "no committed line is lost or repeated after a {name} resize: {all:?}"
        );
    }
}

#[test]
fn setup_and_teardown_toggle_bracketed_paste() {
    let mut term = Term::new(20, 5);
    assert!(
        !term.bracketed_paste(),
        "a fresh terminal has bracketed paste off"
    );
    term.feed(&tongs_tui::setup(tongs_tui::Keys::Legacy));
    assert!(
        term.bracketed_paste(),
        "setup turns bracketed paste on, so a paste arrives as one event"
    );
    term.feed(&tongs_tui::teardown(tongs_tui::Keys::Legacy));
    assert!(!term.bracketed_paste(), "teardown turns it off again");
    assert!(!term.cursor_hidden(), "teardown leaves the cursor shown");
}

#[test]
fn overlay_leaves_the_main_screen_as_it_was() {
    let mut rig = Rig::new(20, 6);
    rig.show(
        &["history one", "history two"],
        &["live".to_owned(), "> hi".to_owned()],
        Some((4, 1)),
    );
    let before_rows = rig.term.screen_rows();
    let before_cursor = rig.term.cursor();
    let mut overlay = Buffer::new(20, 6);
    overlay.put_str(0, 0, "tree", Style::DEFAULT, 20);
    overlay.put_str(0, 3, "  한글 node", Style::DEFAULT, 20);
    let bytes = rig.pres.present(
        &[],
        &overlay,
        Frame {
            rows: 6,
            cursor: None,
            overlay: true,
        },
    );
    rig.term.feed(&bytes);
    assert!(
        rig.term.alternate_screen(),
        "an overlay is drawn on the alternate screen"
    );
    assert_eq!(
        rig.term.screen_rows().first().map(String::as_str),
        Some("tree"),
        "the overlay's first row shows"
    );
    let inline = Buffer::new(20, 6);
    let mut inline = inline;
    inline.put_str(0, 0, "live", Style::DEFAULT, 20);
    inline.put_str(0, 1, "> hi", Style::DEFAULT, 20);
    let bytes = rig.pres.present(
        &[],
        &inline,
        Frame {
            rows: 2,
            cursor: Some((4, 1)),
            overlay: false,
        },
    );
    rig.term.feed(&bytes);
    assert!(
        !rig.term.alternate_screen(),
        "closing the overlay returns to the main screen"
    );
    assert_eq!(
        rig.term.screen_rows(),
        before_rows,
        "the main screen is exactly as it was before the overlay"
    );
    assert_eq!(rig.term.cursor(), before_cursor, "and so is the cursor");
    assert!(
        !rig.term.cursor_hidden(),
        "and the cursor the overlay hid is drawn again at the caret"
    );
}

#[test]
fn lines_committed_during_an_overlay_wait_for_the_inline_region() {
    let mut rig = Rig::new(20, 6);
    rig.show(&[], &["live".to_owned(), "> ".to_owned()], Some((2, 1)));
    let overlay = Buffer::new(20, 6);
    let held = [Line::styled("arrived while open", Style::DEFAULT)];
    let bytes = rig.pres.present(
        &held,
        &overlay,
        Frame {
            rows: 6,
            cursor: None,
            overlay: true,
        },
    );
    rig.term.feed(&bytes);
    assert!(
        !rig.term.all_lines().iter().any(|l| l.contains("arrived")),
        "a line must not be written under an open overlay"
    );
    rig.committed.push("arrived while open".to_owned());
    rig.show(&[], &["live".to_owned(), "> ".to_owned()], Some((2, 1)));
    rig.assert_matches("after the overlay");
}

/// Opens an overlay over the region `rig` shows, with `arrived` committed while it is up.
fn open_overlay(rig: &mut Rig, arrived: &[Line]) {
    let overlay = Buffer::new(rig.cols, rig.rows);
    let bytes = rig.pres.present(
        arrived,
        &overlay,
        Frame {
            rows: rig.rows,
            cursor: None,
            overlay: true,
        },
    );
    rig.term.feed(&bytes);
}

#[test]
fn a_resize_and_an_overlay_in_either_order_end_with_the_region_drawn_once() {
    let live = ["live a".to_owned(), "> hi".to_owned()];
    for (name, resize_first) in [
        ("resize then overlay", true),
        ("overlay then resize", false),
    ] {
        let mut rig = Rig::new(20, 8);
        for i in 0..3 {
            let committed = format!("c{i}");
            rig.show(&[committed.as_str()], &live, Some((4, 1)));
        }
        let (cols, rows) = (14, 8);
        if resize_first {
            rig.term.resize(cols, rows);
            rig.pres.resize(cols, rows);
            rig.cols = cols;
            rig.rows = rows;
            open_overlay(&mut rig, &[]);
        } else {
            open_overlay(&mut rig, &[]);
            rig.term.resize(cols, rows);
            rig.pres.resize(cols, rows);
            rig.cols = cols;
            rig.rows = rows;
        }
        rig.show(&[], &live, Some((4, 1)));
        rig.assert_matches(name);
        let all = rig.term.all_lines();
        assert_eq!(
            all.iter().filter(|l| *l == "live a").count(),
            1,
            "the region is on the screen once after {name}: {all:?}"
        );
        assert_eq!(
            all.iter().filter(|l| l.starts_with('c')).count(),
            3,
            "and no committed line is lost or repeated after {name}: {all:?}"
        );
    }
}

#[test]
fn lines_committed_under_an_overlay_reach_the_scrollback_when_the_session_ends() {
    let mut rig = Rig::new(20, 6);
    rig.show(
        &["history"],
        &["live".to_owned(), "> ".to_owned()],
        Some((2, 1)),
    );
    open_overlay(
        &mut rig,
        &[
            Line::styled("arrived one", Style::DEFAULT),
            Line::styled("arrived two", Style::DEFAULT),
        ],
    );
    let end = rig.pres.finish();
    rig.term.feed(&end);
    assert!(
        !rig.term.alternate_screen(),
        "the session ends on the main screen"
    );
    assert_eq!(
        rig.term.all_lines(),
        ["history", "arrived one", "arrived two"],
        "the lines the core committed while the overlay was up are in the scrollback, once each, after what was there; \
         the region they took the place of is not drawn again"
    );
    let (col, row) = rig.term.cursor();
    let screen = rig.term.screen_rows();
    assert_eq!(
        (
            col,
            screen
                .get(usize::from(row.saturating_sub(1)))
                .map(String::as_str)
        ),
        (0, Some("arrived two")),
        "the cursor is at the start of the row below the last line"
    );
    assert!(!rig.term.cursor_hidden(), "and it is shown, for the shell");
}

#[test]
fn an_answer_that_arrives_while_the_tree_is_open_is_not_lost_when_the_chat_ends() {
    let (cols, rows) = (60, 14);
    let mut ui = Ui::new(Config {
        cols,
        rows,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
        keys: Keys::Disambiguated,
    });
    let mut term = Term::new(cols, rows);
    let mut script = Script::new();
    script.typed("why is the build red?").enter().wait(160);
    let mut msgs = script.msgs;
    msgs.extend(scenes::tree_overlay());
    let mut after = Script::new();
    after
        .text("The answer arrives while the tree is open.\n\n")
        .wait(80)
        .text("It has a second paragraph.")
        .wait(80)
        .ev(UiEvent::TurnEnded { stop: Stop::Done })
        .wait(80);
    msgs.extend(after.msgs);
    for msg in msgs {
        ui.apply(msg);
        term.feed(&ui.render());
    }
    assert!(
        term.alternate_screen(),
        "the tree is still open when the chat is told to end, as a signal would"
    );
    term.feed(&ui.finish());
    assert_eq!(
        term.all_lines(),
        [
            "› why is the build red?",
            "",
            "The answer arrives while the tree is open.",
            "",
            "It has a second paragraph."
        ],
        "the message and the answer that finished under the open tree are in the scrollback, once each, and the \
         shell's prompt follows them"
    );
}

#[test]
fn a_session_that_ends_under_an_overlay_with_nothing_held_leaves_the_region_as_it_was() {
    let mut rig = Rig::new(20, 6);
    rig.show(
        &["history"],
        &["live".to_owned(), "> hi".to_owned()],
        Some((4, 1)),
    );
    open_overlay(&mut rig, &[]);
    let end = rig.pres.finish();
    rig.term.feed(&end);
    assert!(
        !rig.term.alternate_screen(),
        "the session ends on the main screen"
    );
    assert_eq!(
        rig.term.all_lines(),
        ["history", "live", "> hi"],
        "the region is on the screen as it was before the overlay"
    );
    let (col, row) = rig.term.cursor();
    assert_eq!(
        (
            col,
            rig.term
                .screen_rows()
                .get(usize::from(row.saturating_sub(1)))
                .map(String::as_str)
        ),
        (0, Some("> hi")),
        "and the cursor is below it"
    );
    assert!(!rig.term.cursor_hidden(), "shown for the shell");
}

#[test]
fn text_with_escape_sequences_never_reaches_the_terminal_as_control_bytes() {
    let evil = "ok \x1b]52;c;ZXZpbA==\x07 \x1b[2J \u{9b}31m done";
    let mut buf = Buffer::new(60, 2);
    buf.put_str(0, 0, evil, Style::DEFAULT, 60);
    let committed = [Line::styled(
        evil,
        Palette::new(Theme::Dark, Depth::TrueColor).style(Role::Accent),
    )];
    let mut pres = Presenter::new(60, 4);
    let bytes = pres.present(
        &committed,
        &buf,
        Frame {
            rows: 2,
            cursor: Some((0, 0)),
            overlay: false,
        },
    );
    let mut at = 0usize;
    while let Some(pos) = bytes[at..].iter().position(|b| *b == 0x1b) {
        let next = bytes.get(at + pos + 1).copied();
        assert_eq!(
            next,
            Some(b'['),
            "every ESC the presenter writes starts a CSI sequence, never an OSC: {:?}",
            String::from_utf8_lossy(&bytes)
        );
        at += pos + 1;
    }
    assert!(!bytes.contains(&0x07), "no BEL byte may come from text");
    assert!(
        !String::from_utf8_lossy(&bytes).contains("\u{9b}"),
        "no C1 control may come from text"
    );
    let mut term = Term::new(60, 4);
    term.feed(&bytes);
    assert!(
        term.all_lines().iter().any(|l| l.contains('\u{241b}')),
        "the ESC is shown as its symbol: {:?}",
        term.all_lines()
    );
}

#[test]
fn every_frame_is_one_synchronized_update() {
    let mut presenter = Presenter::new(20, 5);
    let mut buf = Buffer::new(20, 5);
    buf.put_str(0, 0, "hello", Style::DEFAULT, 20);
    let frame = Frame {
        rows: 2,
        cursor: Some((0, 1)),
        overlay: false,
    };
    let bytes = presenter.present(&[Line::styled("done", Style::DEFAULT)], &buf, frame);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert!(
        text.starts_with("\x1b[?2026h") && text.ends_with("\x1b[?2026l"),
        "a frame is wrapped in one synchronized update: {text:?}"
    );
    assert_eq!(
        text.matches("\x1b[?2026h").count(),
        1,
        "and there is exactly one per frame, committed lines included: {text:?}"
    );
    buf.put_str(0, 1, "x", Style::DEFAULT, 20);
    let again = presenter.present(&[], &buf, frame);
    assert!(
        again.starts_with(b"\x1b[?2026h") && again.ends_with(b"\x1b[?2026l"),
        "a small change is wrapped too"
    );
}

#[test]
fn a_resize_re_emits_the_region_even_when_the_frame_is_the_same() {
    let live = ["live a".to_owned(), "> ".to_owned()];
    let mut rig = Rig::new(20, 6);
    rig.show(&["done"], &live, Some((2, 1)));
    rig.term.resize(24, 6);
    rig.pres.resize(24, 6);
    rig.cols = 24;
    let bytes = rig.show(&[], &live, Some((2, 1)));
    assert!(
        !bytes.is_empty(),
        "the terminal may have moved or re-wrapped the region, so the next frame draws it again"
    );
    assert!(
        String::from_utf8_lossy(&bytes).contains("live a"),
        "and it draws the text, not only a move: {:?}",
        String::from_utf8_lossy(&bytes)
    );
    rig.assert_matches("same frame after resize");
}
