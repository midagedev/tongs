//! The quieting pass (2026-12-13), read from the cells a frame draws. A full-width band means a selected row or a block of
//! content, and nothing else: a live row stands on the terminal's own background, and a live clock is never louder than
//! the text it times. The context is said in one place: the hint row, or the rule's micro-bar where there is no hint row.

use super::super::*;
use super::{drawn, enter, event, state, type_text};
use crate::buffer::Cell;
use crate::event::{Held, Tokens};
use crate::style::{Attrs, Color, Palette, Role};

/// The text of a row of cells.
fn text(row: &[Cell]) -> String {
    row.iter().map(Cell::text).collect()
}

/// The row of the frame that holds `needle`.
fn row_with<'a>(rows: &'a [Vec<Cell>], needle: &str) -> &'a [Cell] {
    rows.iter()
        .find(|row| text(row).contains(needle))
        .map_or_else(
            || {
                panic!(
                    "a row holds `{needle}`: {:?}",
                    rows.iter().map(|row| text(row)).collect::<Vec<_>>()
                )
            },
            Vec::as_slice,
        )
}

/// The index of the first cell of `needle` in `row`, reading the cells' text in order.
fn cell_of(row: &[Cell], needle: &str) -> Option<usize> {
    (0..row.len()).find(|start| {
        let mut rest = needle;
        for cell in row.iter().skip(*start) {
            let glyph = cell.text();
            if glyph.is_empty() {
                continue;
            }
            match rest.strip_prefix(glyph.as_str()) {
                Some(after) => rest = after,
                None => return false,
            }
            if rest.is_empty() {
                return true;
            }
        }
        false
    })
}

/// Every cell of `row` stands on the terminal's own background.
fn assert_no_band(row: &[Cell], what: &str) {
    for (x, cell) in row.iter().enumerate() {
        assert_eq!(
            cell.style().bg,
            Color::Default,
            "{what}: cell {x} `{}` of `{}` is on a tint, and a live row has no band",
            cell.text(),
            text(row)
        );
    }
}

/// The clock `clock` in `row` is the dim ash, not bold, on no tint.
fn assert_quiet_clock(row: &[Cell], clock: &str, palette: Palette, what: &str) {
    let x = cell_of(row, clock)
        .unwrap_or_else(|| panic!("{what}: the row `{}` has the clock {clock}", text(row)));
    let style = row.get(x).map(Cell::style).unwrap_or_default();
    assert_eq!(
        style,
        palette.style(Role::Dim),
        "{what}: the clock {clock} is the dim ash"
    );
    assert!(
        !style.attrs.contains(Attrs::BOLD),
        "{what}: the clock {clock} is not bold"
    );
}

/// A turn the person sent: a run begins at the clock's first instant.
fn running() -> State {
    let mut s = state(72, 24);
    type_text(&mut s, "q");
    enter(&mut s);
    s
}

fn tick(s: &mut State, ms: u64) {
    reduce(s, Msg::Tick { at: Mono(ms) });
}

#[test]
fn a_running_tool_and_the_row_that_counts_the_rest_stand_on_no_band_and_time_quietly() {
    // FAIL-first: the tool row was painted on the code surface across the width and its clock was hot, bold, on it.
    let mut s = running();
    for id in 1..=3 {
        event(
            &mut s,
            UiEvent::ToolStarted {
                id,
                name: "shell".to_owned(),
                command: Some("cargo test parser".to_owned()),
            },
        );
    }
    tick(&mut s, 3_000);
    let rows = drawn(&s);
    let tool = row_with(&rows, "shell cargo test parser");
    assert_no_band(tool, "a running tool");
    assert_quiet_clock(tool, "(3s)", s.palette, "a running tool");
    assert_no_band(
        row_with(&rows, "more running"),
        "the row that counts the rest",
    );
}

#[test]
fn a_running_shell_stands_on_no_band_and_times_quietly() {
    let mut s = state(72, 24);
    type_text(&mut s, "!sleep 9");
    enter(&mut s);
    tick(&mut s, 3_000);
    let rows = drawn(&s);
    let shell = row_with(&rows, "! sleep 9");
    assert_no_band(shell, "a running !shell");
    assert_quiet_clock(shell, "(3s)", s.palette, "a running !shell");
}

#[test]
fn the_thinking_row_stands_on_no_band_and_times_quietly() {
    let mut s = running();
    // The clock is the line's: two steps of the cycle from the default, which shows the thought whole.
    event(
        &mut s,
        UiEvent::ShowIs {
            show: Show::default().thinking_cycled().thinking_cycled(),
        },
    );
    event(
        &mut s,
        UiEvent::ReasoningDelta {
            text: "Look at the failing test first.".to_owned(),
        },
    );
    tick(&mut s, 3_000);
    let rows = drawn(&s);
    let thinking = row_with(&rows, "thinking");
    assert_no_band(thinking, "the thinking row");
    assert_quiet_clock(thinking, "(3s)", s.palette, "the thinking row");
}

/// A state with the header drawn and the context at `used` of `window` tokens, on `rows` rows of 90 columns.
fn with_context(rows: u16, used: u64, window: u64) -> State {
    let mut s = state(90, rows);
    event(
        &mut s,
        UiEvent::Opened {
            model: "qwen-27b".to_owned(),
            engine: "bloomery".to_owned(),
            folder: "~/work".to_owned(),
            held: Held::Empty,
        },
    );
    event(
        &mut s,
        UiEvent::Context {
            used: Tokens(used),
            window: Some(Tokens(window)),
            images: 0,
        },
    );
    s
}

#[test]
fn the_context_is_said_by_the_hint_row_where_there_is_one_and_by_the_micro_bar_where_there_is_none()
{
    // FAIL-first: the rule drew the micro-bar beside the hint row's `ctx (80%)`: the same figure twice.
    let s = with_context(24, 80_000, 100_000);
    let rows = drawn(&s);
    let rule = text(row_with(&rows, "───"));
    assert!(
        !rule.contains('▪') && !rule.contains('▫'),
        "with a hint row the rule has no micro-bar: {rule:?}"
    );
    assert!(
        rows.iter()
            .any(|row| text(row).contains("80k/100k ctx (80%)")),
        "and the hint row says the context: {:?}",
        rows.iter().map(|row| text(row)).collect::<Vec<_>>()
    );
    // Seven rows have no hint row (it comes from eight): the rule says the context, and nothing else does.
    let short = with_context(7, 80_000, 100_000);
    let rows = drawn(&short);
    let rule = text(row_with(&rows, "───"));
    assert!(
        rule.contains("▪▪▪▪▫"),
        "with no hint row the rule has the micro-bar, 80 % of five cells: {rule:?}"
    );
    assert!(
        !rows.iter().any(|row| text(row).contains("ctx (")),
        "and no row says `ctx (` as well: {:?}",
        rows.iter().map(|row| text(row)).collect::<Vec<_>>()
    );
}

#[test]
fn the_hint_rows_context_share_is_warn_from_85_percent_and_never_moves() {
    // FAIL-first: from 85 % the share was the error colour, bold, and the micro-bar pulsed beside it.
    for (used, role, what) in [
        (85_000, Role::Warn, "85 %"),
        (99_000, Role::Warn, "99 %"),
        (30_000, Role::Dim, "30 %"),
    ] {
        let mut s = with_context(24, used, 100_000);
        let share = format!("({}%)", used / 1_000);
        let styles_at = |s: &State| {
            let rows = drawn(s);
            let hint = rows.last().cloned().unwrap_or_default();
            let x = cell_of(&hint, &share)
                .unwrap_or_else(|| panic!("{what}: the hint row `{}` has {share}", text(&hint)));
            hint.get(x).map(Cell::style).unwrap_or_default()
        };
        let still = styles_at(&s);
        assert_eq!(
            still,
            s.palette.style(role),
            "{what}: the share of the context is {role:?}, not bold"
        );
        // A turn runs under full motion and the clock moves a breath on: the share does not.
        type_text(&mut s, "q");
        enter(&mut s);
        tick(&mut s, 4 * 80);
        assert_eq!(
            styles_at(&s),
            still,
            "{what}: the share of the context has no pulse while a turn runs"
        );
    }
}
