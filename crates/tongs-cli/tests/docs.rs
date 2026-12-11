#![cfg(test)]
//! Docs that state what tongs has or does, checked against what they count or what the code is tested to do.
//!
//! `docs/features.md` is the work list: a row says `yes` in the commit that builds the feature, and its count line is
//! counted from the rows, never kept by hand. `docs/design.md` lists what the projection merges into one user message
//! (D12); the code's own test for each item of the list is `tongs-core`'s `tests/run_api/command.rs` and
//! `tests/run_api/compaction.rs`.

const FEATURES: &str = include_str!("../../../docs/features.md");
const DESIGN: &str = include_str!("../../../docs/design.md");

/// The cells of each row of features.md's table, outside its header and its rule.
fn feature_rows() -> Vec<Vec<String>> {
    FEATURES
        .lines()
        .filter(|line| line.starts_with("| ") && !line.starts_with("| feature "))
        .map(|line| {
            line.trim()
                .trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().to_owned())
                .collect()
        })
        .collect()
}

/// How many rows say `status` in the column that says what tongs has (`yes`, `partial`, `in progress` or `no`, then
/// anything in parentheses).
fn rows_saying(rows: &[Vec<String>], status: &str) -> usize {
    rows.iter()
        .filter(|row| {
            row.get(3).is_some_and(|cell| {
                cell.strip_prefix(status)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
            })
        })
        .count()
}

#[test]
fn the_features_count_line_is_counted_from_its_rows() {
    let rows = feature_rows();
    let counted = format!(
        "{} rows: {} yes, {} partial, {} in progress, {} no.",
        rows.len(),
        rows_saying(&rows, "yes"),
        rows_saying(&rows, "partial"),
        rows_saying(&rows, "in progress"),
        rows_saying(&rows, "no"),
    );
    assert_eq!(
        rows_saying(&rows, "yes")
            + rows_saying(&rows, "partial")
            + rows_saying(&rows, "in progress")
            + rows_saying(&rows, "no"),
        rows.len(),
        "every row says yes, partial, in progress or no in its fourth cell"
    );
    assert!(
        FEATURES.lines().any(|line| line == counted),
        "docs/features.md ends with the line the rows give: {counted}"
    );
}

#[test]
fn the_context_meter_row_says_yes_because_the_status_line_shows_the_prompt_the_engine_counted() {
    let rows = feature_rows();
    let row = rows
        .iter()
        .find(|row| row.first().map(String::as_str) == Some("Context meter"));
    let status = row.and_then(|row| row.get(3)).map(String::as_str);
    assert!(
        status.is_some_and(|cell| cell.starts_with("yes")),
        "the chat's status line shows `44k ctx` and, with the window named, `44k/131k ctx (33%)` (tests: \
         `the_meter_shows_the_prompt_with_its_window_and_share_where_the_file_names_one`), so the row says yes: {status:?}"
    );
}

#[test]
fn the_design_s_list_of_user_renders_that_merge_names_a_command_s_note() {
    let start = DESIGN
        .find("- **Consecutive user-role renders merge** (D12)")
        .unwrap_or(DESIGN.len());
    let item: String = DESIGN
        .get(start..)
        .unwrap_or_default()
        .lines()
        .enumerate()
        .take_while(|(at, line)| *at == 0 || !line.starts_with("- **"))
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        !item.is_empty() && item.contains("command's note") && item.contains("context note"),
        "the projection merges a command's note (`EntryBody::Command`) with the user entries around it, and design §3.4 \
         says so, and so is the context note (`EntryBody::Note`, 2026-12-12); the code's test is \
         `a_command_is_journaled_synced_and_the_next_request_reads_its_note_with_the_prompt`: {item}"
    );
}
