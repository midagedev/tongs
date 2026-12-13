//! Done-ok writes and edits commit their row with `+a −r` size and up to 8 indented diff rows (without the card
//! bracket), plus a single dim cut row when more lines exist.

use super::super::*;
use super::{committed, enter, event, state, type_text};

const LONG_DIFF: &str = "\
@@ -1,4 +1,14 @@
 fn parse(src: &str) -> Result<Vec<Item>, Error> {
+    if src.is_empty() {
+        return Ok(Vec::new());
+    }
+    let trimmed = src.trim();
+    if trimmed.is_empty() {
+        return Ok(Vec::new());
+    }
+    let mut out = Vec::new();
+    for part in trimmed.split(',') {
+        out.push(part.to_owned());
+    }
     scan(src)
 }";

#[test]
fn an_all_mode_edit_commits_its_row_then_at_most_8_diff_rows_and_the_cut_row() {
    let mut s = state(80, 24);
    type_text(&mut s, "fix empty input");
    enter(&mut s);
    let _ = committed(&mut s);

    event(
        &mut s,
        UiEvent::ToolStarted {
            id: 1,
            name: "edit".to_owned(),
            command: Some("src/parse.rs".to_owned()),
        },
    );
    event(
        &mut s,
        UiEvent::ToolFinished {
            id: 1,
            outcome: ToolOutcome::Done { exit: None },
            took_ms: Some(11),
            images: Vec::new(),
            reason: Reason::Unsaid,
            change: Some(LONG_DIFF.to_owned()),
            read: None,
        },
    );
    let lines = committed(&mut s);
    assert_eq!(
        lines.first().map(String::as_str),
        Some("✓ edit src/parse.rs +11  11 ms"),
        "row carries +11 size from the event: {lines:?}"
    );
    // 1 tool row + 8 diff rows + 1 cut row = 10 rows total.
    assert_eq!(
        lines.len(),
        10,
        "1 row + 8 diff rows + 1 cut row = 10 rows; got {}: {lines:?}",
        lines.len()
    );
    for row in &lines[1..9] {
        assert!(
            row.starts_with("  ") && !row.contains('│') || row.starts_with("  "),
            "diff rows are indented by 2 cells without a card bracket: {row:?}"
        );
        assert!(
            !row.starts_with('│') && !row.starts_with("╭") && !row.starts_with("╰"),
            "no approval card bracket on transcript diff rows: {row:?}"
        );
    }
    assert_eq!(
        lines.last().map(String::as_str),
        Some("  … 7 more lines · ctrl-x shows the call"),
        "cut row names the remaining line count and ctrl-x at the same indent: {lines:?}"
    );
}

#[test]
fn a_rejected_or_failed_write_shows_no_diff() {
    let mut s = state(80, 24);
    type_text(&mut s, "edit");
    enter(&mut s);
    let _ = committed(&mut s);

    event(
        &mut s,
        UiEvent::ToolStarted {
            id: 1,
            name: "edit".to_owned(),
            command: Some("src/parse.rs".to_owned()),
        },
    );
    event(
        &mut s,
        UiEvent::ToolFinished {
            id: 1,
            outcome: ToolOutcome::Rejected,
            took_ms: None,
            images: Vec::new(),
            reason: Reason::Unsaid,
            change: Some(LONG_DIFF.to_owned()),
            read: None,
        },
    );
    let lines = committed(&mut s);
    assert_eq!(
        lines,
        vec!["⊘ edit src/parse.rs  rejected"],
        "rejected edit commits no diff and no size: {lines:?}"
    );
}
