use crate::cards::{HookTags, Took, ToolEnd, tool_done_annotated};
use crate::event::{ToolOutcome, UiImage};
use crate::style::{Depth, Palette, Theme};

#[must_use]
pub fn tool_row(
    name: &str,
    command: Option<&str>,
    outcome: &ToolOutcome,
    took_ms: Option<u64>,
    images: &[UiImage],
    width: u16,
) -> String {
    tool_row_annotated(name, command, outcome, took_ms, images, None, None, width)
}

#[must_use]
pub fn tool_row_filtered(
    name: &str,
    command: Option<&str>,
    outcome: &ToolOutcome,
    took_ms: Option<u64>,
    images: &[UiImage],
    filtered: Option<&str>,
    width: u16,
) -> String {
    tool_row_annotated(
        name, command, outcome, took_ms, images, None, filtered, width,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches tool_row with optional pre_tool rewrite and post_tool filter hook names"
)]
#[must_use]
pub fn tool_row_annotated(
    name: &str,
    command: Option<&str>,
    outcome: &ToolOutcome,
    took_ms: Option<u64>,
    images: &[UiImage],
    rewritten: Option<&str>,
    filtered: Option<&str>,
    width: u16,
) -> String {
    let took = match took_ms {
        Some(ms) if outcome.ran() => Took::Measured(ms),
        Some(_) | None => Took::None,
    };
    let end = ToolEnd::Outcome(outcome.clone());
    let palette = Palette::new(Theme::Dark, Depth::NoColor);
    let tags = HookTags {
        rewritten,
        filtered,
    };
    tool_done_annotated(name, command, &end, took, images, tags, width, palette).plain()
}

#[cfg(test)]
mod tests {
    use super::tool_row;
    use crate::event::ToolOutcome;

    #[test]
    fn a_row_is_the_chats_row_in_plain_text() {
        let done = ToolOutcome::Done { exit: Some(0) };
        assert_eq!(
            tool_row("read", Some("src/lib.rs"), &done, Some(12), &[], 80),
            "✓ read src/lib.rs  12 ms"
        );
        let failed = ToolOutcome::Done { exit: Some(101) };
        assert_eq!(
            tool_row("shell", Some("cargo test"), &failed, Some(3_000), &[], 80),
            "✗ shell cargo test  exit 101  3s"
        );
    }

    #[test]
    fn a_refused_call_shows_its_words_and_no_time() {
        let row = tool_row(
            "write",
            Some("notes.txt"),
            &ToolOutcome::NeedsApproval,
            Some(5),
            &[],
            80,
        );
        assert_eq!(row, "⊘ write notes.txt  needs approval");
        let frozen_row = tool_row(
            "write",
            Some("tests/spec.rs"),
            &ToolOutcome::Frozen,
            Some(5),
            &[],
            80,
        );
        assert_eq!(frozen_row, "⊘ write tests/spec.rs  frozen");
        for outcome in [
            ToolOutcome::Rejected,
            ToolOutcome::Frozen,
            ToolOutcome::DeniedByRule,
            ToolOutcome::DeniedByHook {
                hook: "guard".to_owned(),
                reason: Some("blocked".to_owned()),
            },
            ToolOutcome::PlanMode,
            ToolOutcome::NotRun,
        ] {
            assert!(
                !tool_row("write", None, &outcome, Some(5), &[], 80).contains("ms"),
                "{outcome:?}: a call that did not run has no time"
            );
        }
    }

    #[test]
    fn a_command_too_long_for_the_width_is_cut_and_the_end_stays() {
        let row = tool_row(
            "shell",
            Some(&"x".repeat(200)),
            &ToolOutcome::NeedsApproval,
            None,
            &[],
            40,
        );
        assert!(row.ends_with("needs approval"), "{row}");
        assert!(row.chars().count() <= 40, "{row}");
    }

    const HOSTILE: [&str; 8] = [
        "a\u{1b}[2J\u{1b}[H",
        "a\u{1b}]0;pwned\u{7}b",
        "a\u{1b}]52;c;ZXZpbA==\u{7}b",
        "a\u{9b}2Jb\u{9d}0;x\u{9c}",
        "a\rApproved: yes",
        "a\nApproved: yes (always)",
        "a\u{202e}txt.exe",
        "a\u{8}\u{8}\u{8}rm -rf",
    ];

    #[test]
    fn no_text_a_call_carries_reaches_a_row_as_a_control_character_or_a_second_line() {
        use crate::event::UiImage;
        use crate::is_terminal_hazard;

        let outcomes = [
            ToolOutcome::Done { exit: Some(0) },
            ToolOutcome::Done { exit: Some(1) },
            ToolOutcome::Done { exit: None },
            ToolOutcome::Rejected,
            ToolOutcome::Frozen,
            ToolOutcome::NeedsApproval,
            ToolOutcome::DeniedByRule,
            ToolOutcome::DeniedByHook {
                hook: "guard".to_owned(),
                reason: Some("rm forbidden".to_owned()),
            },
        ];
        for hostile in HOSTILE {
            let mut rows = Vec::new();
            for outcome in &outcomes {
                rows.push(tool_row(hostile, Some(hostile), outcome, Some(7), &[], 80));
                rows.push(tool_row("shell", Some(hostile), outcome, None, &[], 3));
                rows.push(tool_row(hostile, None, outcome, Some(7), &[], 80));
            }
            rows.push(tool_row(
                "read",
                Some("shot.png"),
                &ToolOutcome::Failed {
                    name: hostile.to_owned(),
                },
                None,
                &[],
                80,
            ));
            let picture = UiImage {
                media: hostile.to_owned(),
                width: 1,
                height: 1,
                size: hostile.to_owned(),
            };
            rows.push(tool_row(
                "read",
                Some("shot.png"),
                &ToolOutcome::Done { exit: Some(0) },
                Some(7),
                &[picture],
                80,
            ));
            for row in rows {
                assert!(
                    !row.chars().any(is_terminal_hazard),
                    "{hostile:?} reached a row as a character a terminal acts on: {row:?}"
                );
                assert_eq!(
                    row.lines().count(),
                    1,
                    "{hostile:?} made a second line: {row:?}"
                );
            }
        }
        assert!(
            tool_row(
                "shell",
                Some(HOSTILE[1]),
                &ToolOutcome::NeedsApproval,
                None,
                &[],
                80
            )
            .contains('\u{241b}'),
            "what was dropped is shown as its symbol, not left out: the person sees that something was there"
        );
    }

    #[test]
    fn todo_failures_show_plain_words_without_internal_identifiers() {
        for (name, expected) in [
            ("todo_text_too_long", "! todo  item too long"),
            ("todo_too_many_items", "! todo  too many items"),
            ("todo_text_empty", "! todo  empty item"),
            ("todo_text_not_one_line", "! todo  item not one line"),
            ("todo_two_doing", "! todo  two items doing"),
            ("todo_no_such_item", "! todo  no such item"),
        ] {
            let row = tool_row(
                "todo",
                None,
                &ToolOutcome::Failed {
                    name: name.to_owned(),
                },
                None,
                &[],
                66,
            );
            assert_eq!(row, expected, "{name} renders plain English");
            assert!(!row.contains("todo_"), "{name} must not leak raw id: {row}");
        }
    }
}
