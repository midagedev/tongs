use super::super::*;
use super::{drawn, enter, event, state, type_text};
use crate::buffer::Cell;
use crate::event::{Held, Tokens};
use crate::style::{Attrs, Color, Palette, Role};

fn text(row: &[Cell]) -> String {
    row.iter().map(Cell::text).collect()
}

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
