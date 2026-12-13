//! Consecutive ok calls of `read`, `list` or `grep` fold into one row in the live region and commit once when the
//! run closes.

use super::super::*;
use super::{committed, delta, enter, event, screen, state, type_text};
use crate::Role;
use crate::event::Ask;

fn start(s: &mut State, id: u64, name: &str, target: Option<&str>) {
    event(
        s,
        UiEvent::ToolStarted {
            id,
            name: name.to_owned(),
            command: target.map(str::to_owned),
        },
    );
}

fn finish_ok(s: &mut State, id: u64, took_ms: u64) {
    finish_read(s, id, took_ms, None);
}

fn finish_read(s: &mut State, id: u64, took_ms: u64, read: Option<ReadSpan>) {
    event(
        s,
        UiEvent::ToolFinished {
            id,
            outcome: ToolOutcome::Done { exit: None },
            took_ms: Some(took_ms),
            images: Vec::new(),
            reason: Reason::Unsaid,
            change: None,
            read,
        },
    );
}

fn tool_rows(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .map(String::as_str)
        .filter(|line| line.starts_with('✓') || line.starts_with('✗'))
        .collect()
}

#[test]
fn grep_grep_read_read_read_folds_into_two_rows() {
    let mut s = state(100, 24);
    type_text(&mut s, "check grep");
    enter(&mut s);
    let _ = committed(&mut s);

    start(&mut s, 1, "grep", Some("crates"));
    finish_ok(&mut s, 1, 166);
    start(&mut s, 2, "grep", Some("crates"));
    finish_ok(&mut s, 2, 67);
    start(
        &mut s,
        3,
        "read",
        Some("crates/tongs-core/src/tools/files.rs"),
    );
    finish_ok(&mut s, 3, 0);
    start(&mut s, 4, "read", Some("crates/tongs-core/src/tools/cx.rs"));
    finish_ok(&mut s, 4, 1);
    start(
        &mut s,
        5,
        "read",
        Some("crates/tongs-core/tests/tools_suite/files.rs"),
    );
    finish_ok(&mut s, 5, 0);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    let lines = committed(&mut s);
    let rows = tool_rows(&lines);
    assert_eq!(
        rows,
        vec![
            "✓ grep ×2  crates",
            "✓ read ×3  tools/files.rs · cx.rs · tools_suite/files.rs",
        ],
        "two greps and three reads fold into two rows; got: {lines:?}"
    );
    reduce(&mut s, Msg::Key(Key::ctrl('x')));
    let (inspect_rows, _) = screen(&s);
    assert!(
        inspect_rows.iter().any(|row| row.contains("5 tools")),
        "Ctrl-X inspect still holds one entry per call: {inspect_rows:?}"
    );
}

#[test]
fn a_failed_grep_inside_a_run_closes_it_and_keeps_its_own_row_and_reason() {
    let mut s = state(100, 24);
    type_text(&mut s, "search");
    enter(&mut s);
    let _ = committed(&mut s);

    start(&mut s, 1, "grep", Some("crates"));
    finish_ok(&mut s, 1, 100);
    start(&mut s, 2, "grep", Some("tests"));
    finish_ok(&mut s, 2, 80);
    start(&mut s, 3, "grep", Some("docs"));
    event(
        &mut s,
        UiEvent::ToolFinished {
            id: 3,
            outcome: ToolOutcome::Done { exit: Some(2) },
            took_ms: Some(50),
            images: Vec::new(),
            reason: Reason::Said {
                line: "regex syntax error".to_owned(),
            },
            change: None,
            read: None,
        },
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    let lines = committed(&mut s);
    let kept: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(
        kept,
        vec![
            "✓ grep ×2  crates · tests",
            "✗ grep docs  exit 2  50 ms",
            "  regex syntax error",
        ],
        "exit 2 closes the earlier run and keeps its own ✗ row and reason row; got: {lines:?}"
    );
}

#[test]
fn a_thought_between_two_reads_gives_two_rows() {
    let mut s = state(100, 24);
    type_text(&mut s, "read two");
    enter(&mut s);
    let _ = committed(&mut s);

    start(&mut s, 1, "read", Some("src/a.rs"));
    finish_ok(&mut s, 1, 1);
    event(
        &mut s,
        UiEvent::ReasoningDelta {
            text: "now check b".to_owned(),
        },
    );
    start(&mut s, 2, "read", Some("src/b.rs"));
    finish_ok(&mut s, 2, 2);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    let lines = committed(&mut s);
    let rows = tool_rows(&lines);
    assert_eq!(
        rows,
        vec!["✓ read src/a.rs  1 ms", "✓ read src/b.rs  2 ms"],
        "a thought between two reads prevents them from folding; got: {lines:?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("now check b")),
        "the thought row sits between the two reads: {lines:?}"
    );
}

#[test]
fn an_open_fold_draws_first_in_the_live_region_above_a_running_same_tool() {
    let mut s = state(80, 24);
    type_text(&mut s, "look");
    enter(&mut s);
    let _ = committed(&mut s);

    start(&mut s, 1, "read", Some("src/a.rs"));
    finish_ok(&mut s, 1, 1);
    assert!(
        committed(&mut s).is_empty(),
        "an open run of one call is held in the live region, not committed yet"
    );
    let (live, _) = screen(&s);
    assert_eq!(
        live.first().map(String::as_str),
        Some("✓ read src/a.rs  1 ms"),
        "a run of one draws as today's row at the top of the live region: {live:?}"
    );

    start(&mut s, 2, "read", Some("src/b.rs"));
    let (live, _) = screen(&s);
    assert_eq!(
        live.first().map(String::as_str),
        Some("✓ read src/a.rs  1 ms"),
        "the fold stays on the first row while the next call of the same tool runs: {live:?}"
    );
    assert!(
        live.get(1).is_some_and(|row| row.contains("read src/b.rs")),
        "the running call sits under the open fold: {live:?}"
    );

    finish_ok(&mut s, 2, 2);
    let (live, _) = screen(&s);
    assert_eq!(
        live.first().map(String::as_str),
        Some("✓ read ×2  a.rs · b.rs"),
        "the second ok call joins the fold in place: {live:?}"
    );
    assert!(
        committed(&mut s).is_empty(),
        "the open fold is still not committed"
    );

    start(&mut s, 3, "shell", Some("cargo test"));
    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec!["✓ read ×2  a.rs · b.rs"],
        "starting a non-foldable tool commits the open fold first: {lines:?}"
    );
}

#[test]
fn approval_card_notice_and_text_close_an_open_fold() {
    let mut s = state(80, 24);
    type_text(&mut s, "work");
    enter(&mut s);
    let _ = committed(&mut s);

    start(&mut s, 1, "list", Some("crates/a"));
    finish_ok(&mut s, 1, 1);
    start(&mut s, 2, "list", Some("crates/b"));
    finish_ok(&mut s, 2, 1);
    event(
        &mut s,
        UiEvent::ApprovalRequested {
            id: 3,
            tool: "shell".to_owned(),
            ask: Ask::Command {
                command: "cargo test".to_owned(),
                folder: None,
            },
            always: None,
            guard: None,
        },
    );
    let after_card = committed(&mut s);
    assert_eq!(
        tool_rows(&after_card),
        vec!["✓ list ×2  a · b"],
        "an approval card closes the open fold: {after_card:?}"
    );

    // Dismiss the card by starting and finishing a new fold closed by a notice, then text.
    start(&mut s, 4, "read", Some("src/x.rs"));
    finish_ok(&mut s, 4, 1);
    start(&mut s, 5, "read", Some("src/y.rs"));
    finish_ok(&mut s, 5, 1);
    event(
        &mut s,
        UiEvent::Info {
            text: "heads up".to_owned(),
        },
    );
    let after_notice = committed(&mut s);
    assert_eq!(
        tool_rows(&after_notice),
        vec!["✓ read ×2  x.rs · y.rs"],
        "a notice closes the open fold: {after_notice:?}"
    );

    start(&mut s, 6, "read", Some("src/z.rs"));
    finish_ok(&mut s, 6, 4);
    event(&mut s, delta("Done."));
    let after_text = committed(&mut s);
    assert_eq!(
        tool_rows(&after_text),
        vec!["✓ read src/z.rs  4 ms"],
        "text closes a single-call run as today's row: {after_text:?}"
    );
}

#[test]
fn non_foldable_tools_never_fold() {
    let mut s = state(80, 24);
    type_text(&mut s, "run");
    enter(&mut s);
    let _ = committed(&mut s);

    start(&mut s, 1, "shell", Some("echo 1"));
    finish_ok(&mut s, 1, 5);
    start(&mut s, 2, "shell", Some("echo 2"));
    finish_ok(&mut s, 2, 5);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec!["✓ shell echo 1  5 ms", "✓ shell echo 2  5 ms"],
        "shell calls keep one row each: {lines:?}"
    );
}

#[test]
fn a_fold_sums_time_from_one_second_and_truncates_with_plus_k_at_40_cols() {
    let mut s = state(40, 12);
    type_text(&mut s, "read many");
    enter(&mut s);
    let _ = committed(&mut s);

    for (id, path, ms) in [
        (1, "crates/tongs-core/src/tools/files.rs", 400),
        (2, "crates/tongs-core/src/tools/cx.rs", 400),
        (3, "crates/tongs-core/tests/tools_suite/files.rs", 300),
        (4, "crates/tongs-core/src/tools/files/grep.rs", 200),
    ] {
        start(&mut s, id, "read", Some(path));
        finish_ok(&mut s, id, ms);
    }
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    let lines = committed(&mut s);
    let rows = tool_rows(&lines);
    assert_eq!(rows.len(), 1, "four reads fold into one row: {lines:?}");
    let row = rows[0];
    assert!(
        crate::width::display_width(row) <= 40,
        "folded row fits 40 cols: {row:?}"
    );
    assert!(
        row.starts_with("✓ read ×4  tools/files.rs"),
        "glyph, name, count and first target stay: {row:?}"
    );
    assert!(
        row.contains(" +") && row.ends_with("  1s"),
        "dropped targets show +K and total >= 1s shows elapsed time: {row:?}"
    );
}

#[test]
fn a_ranged_read_shows_its_en_dash_range() {
    let mut s = state(80, 24);
    type_text(&mut s, "read range");
    enter(&mut s);
    let _ = committed(&mut s);

    start(&mut s, 1, "read", Some("grep.rs:120\u{2013}180"));
    finish_read(
        &mut s,
        1,
        5,
        Some(ReadSpan::Range {
            first: 120,
            last: 180,
        }),
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec!["✓ read grep.rs:120\u{2013}180  5 ms"],
        "ranged read shows path:first–last with en dash: {lines:?}"
    );
}

#[test]
fn an_open_read_shows_its_reported_line_count_in_dim_and_never_guesses() {
    let mut s = state(80, 24);
    type_text(&mut s, "open read");
    enter(&mut s);
    let _ = committed(&mut s);

    start(&mut s, 1, "read", Some("grep.rs"));
    finish_read(&mut s, 1, 5, Some(ReadSpan::Lines { lines: 412 }));
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    let raw = commit(&mut s);
    let read_line = raw
        .iter()
        .find(|line| line.plain().starts_with("✓ read"))
        .expect("committed read row");
    assert_eq!(
        read_line.plain(),
        "✓ read grep.rs  412 lines  5 ms",
        "open read shows reported line count"
    );
    let dim = s.palette.style(Role::Dim);
    assert!(
        read_line
            .spans()
            .iter()
            .any(|span| span.text().contains("412 lines") && span.style() == dim),
        "line count is styled in Role::Dim: {:?}",
        read_line.spans()
    );

    // Without a reported count (e.g. empty file or unknown), no count is guessed.
    type_text(&mut s, "empty read");
    enter(&mut s);
    let _ = committed(&mut s);
    start(&mut s, 2, "read", Some("empty.rs"));
    finish_read(&mut s, 2, 3, None);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec!["✓ read empty.rs  3 ms"],
        "unknown line count shows path alone: {lines:?}"
    );
}

#[test]
fn a_cut_read_shows_the_range_actually_returned() {
    let mut s = state(80, 24);
    type_text(&mut s, "cut read");
    enter(&mut s);
    let _ = committed(&mut s);

    // Open read cut short by the tool at line 200.
    start(&mut s, 1, "read", Some("big.rs"));
    finish_read(
        &mut s,
        1,
        8,
        Some(ReadSpan::Range {
            first: 1,
            last: 200,
        }),
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec!["✓ read big.rs:1\u{2013}200  8 ms"],
        "cut open read shows actual returned range: {lines:?}"
    );

    // Ranged read 120–500 cut short at line 260.
    type_text(&mut s, "cut ranged");
    enter(&mut s);
    let _ = committed(&mut s);
    start(&mut s, 2, "read", Some("big.rs:120\u{2013}500"));
    finish_read(
        &mut s,
        2,
        6,
        Some(ReadSpan::Range {
            first: 120,
            last: 260,
        }),
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec!["✓ read big.rs:120\u{2013}260  6 ms"],
        "cut ranged read replaces requested range with actual returned range: {lines:?}"
    );
}

#[test]
fn a_fold_of_reads_keeps_ranges_and_disambiguates_paths_only() {
    let mut s = state(100, 24);
    type_text(&mut s, "fold ranges");
    enter(&mut s);
    let _ = committed(&mut s);

    // Mixed ranged and open read fold: `files.rs:1–80 · cx.rs`.
    start(
        &mut s,
        1,
        "read",
        Some("crates/tongs-core/src/tools/files.rs:1\u{2013}80"),
    );
    finish_read(&mut s, 1, 2, Some(ReadSpan::Range { first: 1, last: 80 }));
    start(&mut s, 2, "read", Some("crates/tongs-core/src/tools/cx.rs"));
    finish_read(&mut s, 2, 1, Some(ReadSpan::Lines { lines: 90 }));
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec!["✓ read ×2  files.rs:1\u{2013}80 · cx.rs"],
        "fold carries range suffixes alongside open reads: {lines:?}"
    );

    // Colliding basenames with ranges disambiguate the path part, while two ranges of the same file do not collide.
    type_text(&mut s, "fold colliding ranges");
    enter(&mut s);
    let _ = committed(&mut s);
    start(
        &mut s,
        3,
        "read",
        Some("crates/tongs-core/src/tools/files.rs:1\u{2013}80"),
    );
    finish_read(&mut s, 3, 2, Some(ReadSpan::Range { first: 1, last: 80 }));
    start(
        &mut s,
        4,
        "read",
        Some("crates/tongs-core/src/tools/files.rs:120\u{2013}180"),
    );
    finish_read(
        &mut s,
        4,
        2,
        Some(ReadSpan::Range {
            first: 120,
            last: 180,
        }),
    );
    start(
        &mut s,
        5,
        "read",
        Some("crates/tongs-core/tests/tools_suite/files.rs:10\u{2013}40"),
    );
    finish_read(
        &mut s,
        5,
        2,
        Some(ReadSpan::Range {
            first: 10,
            last: 40,
        }),
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec![
            "✓ read ×3  tools/files.rs:1\u{2013}80 · tools/files.rs:120\u{2013}180 · tools_suite/files.rs:10\u{2013}40"
        ],
        "colliding basenames disambiguate on path while keeping each range: {lines:?}"
    );

    // Two ranges of the exact same file with no other colliding file stay basename-only.
    type_text(&mut s, "same file two ranges");
    enter(&mut s);
    let _ = committed(&mut s);
    start(
        &mut s,
        6,
        "read",
        Some("crates/tongs-core/src/tools/grep.rs:1\u{2013}40"),
    );
    finish_read(&mut s, 6, 1, Some(ReadSpan::Range { first: 1, last: 40 }));
    start(
        &mut s,
        7,
        "read",
        Some("crates/tongs-core/src/tools/grep.rs:120\u{2013}180"),
    );
    finish_read(
        &mut s,
        7,
        1,
        Some(ReadSpan::Range {
            first: 120,
            last: 180,
        }),
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let lines = committed(&mut s);
    assert_eq!(
        tool_rows(&lines),
        vec!["✓ read ×2  grep.rs:1\u{2013}40 · grep.rs:120\u{2013}180"],
        "two ranges of the same file keep basename:range without spurious parent dir: {lines:?}"
    );
}
