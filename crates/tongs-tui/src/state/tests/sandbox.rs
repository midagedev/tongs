//! The sandbox on the status rule: nothing while it works or was asked off, the machine's named reason beside the mode
//! word when it could not be given, at the four sizes the snapshots use, and never in the way of a card's question.

use super::super::*;
use super::{committed, enter, event, screen, state, type_text};
use crate::event::{Ask, Held};
use crate::permission::{ApprovalMode, SandboxShown};

fn unconfined() -> SandboxShown {
    SandboxShown::Unconfined {
        reason: "sandbox_kernel_too_old".to_owned(),
    }
}

fn refused() -> SandboxShown {
    SandboxShown::Refused {
        reason: "sandbox_nested".to_owned(),
    }
}

/// A state with the header drawn, the mode `ask` and what the host said of the sandbox, if it said anything.
fn opened(cols: u16, rows: u16, shown: Option<SandboxShown>) -> State {
    let mut s = state(cols, rows);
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
        UiEvent::ModeIs {
            mode: ApprovalMode::Ask,
        },
    );
    if let Some(shown) = shown {
        event(&mut s, UiEvent::SandboxIs { shown });
    }
    committed(&mut s);
    s
}

/// The status rule: the first row of the screen that holds rule glyphs.
fn rule_row(s: &State) -> String {
    screen(s)
        .0
        .into_iter()
        .find(|row| row.contains('─'))
        .unwrap_or_default()
}

#[test]
fn a_chat_the_host_said_nothing_of_the_sandbox_to_shows_no_word_of_it() {
    for (cols, rows) in [(100, 30), (80, 24), (40, 12), (20, 3)] {
        let rule = rule_row(&opened(cols, rows, None));
        assert!(!rule.contains("sandbox"), "{cols}x{rows}: {rule:?}");
        let quiet = rule_row(&opened(cols, rows, Some(SandboxShown::Quiet)));
        assert_eq!(
            rule, quiet,
            "{cols}x{rows}: quiet is the same as nothing said"
        );
    }
}

#[test]
fn a_wide_row_has_the_name_and_the_mode_beside_it() {
    let rule = rule_row(&opened(100, 30, Some(unconfined())));
    assert!(
        rule.contains("no sandbox: sandbox_kernel_too_old · mode ask"),
        "{rule:?}"
    );
    assert!(
        rule.ends_with(" ─"),
        "the words sit at the rule's right end: {rule:?}"
    );
    let refusal = rule_row(&opened(100, 30, Some(refused())));
    assert!(
        refusal.contains("sandbox refused: sandbox_nested · mode ask"),
        "{refusal:?}"
    );
}

#[test]
fn the_words_are_on_the_rule_at_all_four_sizes_and_never_overflow_it() {
    for (cols, rows) in [(100, 30), (80, 24), (40, 12), (20, 3)] {
        for shown in [unconfined(), refused()] {
            let rule = rule_row(&opened(cols, rows, Some(shown.clone())));
            let head = match shown {
                SandboxShown::Refused { .. } => "sandbox refused",
                SandboxShown::Unconfined { .. } | SandboxShown::Quiet => "no sandbox",
            };
            // The head is whole at every size, except `sandbox refused` (15 cells) on a 20-cell row, where the rule's
            // own right room (16) holds it too: it is whole there as well.
            assert!(
                rule.contains(head),
                "{cols}x{rows}: the rule says the sandbox in words: {rule:?}"
            );
            assert!(
                rule.ends_with(" ─") && rule.chars().count() <= usize::from(cols),
                "{cols}x{rows}: the words sit at the rule's right end: {rule:?}"
            );
        }
    }
}

/// The longest name a reason has today, 37 cells (48 with the head and its separator): the rule says it whole where it
/// fits beside the mode word, and the head alone where it does not, never a cut name and never an overflow.
#[test]
fn the_longest_reason_name_is_whole_where_it_fits_and_the_head_alone_where_it_does_not() {
    const NAME: &str = "sandbox_protected_inside_write_root";
    for (cols, rows) in [(100, 30), (80, 24), (40, 12), (20, 3)] {
        let shown = SandboxShown::Unconfined {
            reason: NAME.to_owned(),
        };
        let rule = rule_row(&opened(cols, rows, Some(shown)));
        let whole = rule.contains(&format!("no sandbox: {NAME}"));
        assert!(
            whole || rule.contains("no sandbox"),
            "{cols}x{rows}: the name whole or the head alone: {rule:?}"
        );
        if rule.contains("sandbox_protected") {
            assert!(whole, "{cols}x{rows}: a name is never cut: {rule:?}");
        }
        assert!(
            rule.ends_with(" ─") && rule.chars().count() <= usize::from(cols),
            "{cols}x{rows}: the words sit at the rule's right end: {rule:?}"
        );
    }
    // the widest row says the name beside the mode word; the narrowest says the head alone
    let wide = rule_row(&opened(
        100,
        30,
        Some(SandboxShown::Unconfined {
            reason: NAME.to_owned(),
        }),
    ));
    assert!(
        wide.contains(&format!("no sandbox: {NAME} · mode ask")),
        "{wide:?}"
    );
    let narrow = rule_row(&opened(
        20,
        3,
        Some(SandboxShown::Unconfined {
            reason: NAME.to_owned(),
        }),
    ));
    assert!(
        narrow.contains("no sandbox") && !narrow.contains("sandbox_protected"),
        "{narrow:?}"
    );
}

#[test]
fn the_name_gives_way_before_the_head_and_the_head_beside_the_mode_gives_way_last() {
    // 40 columns: the room for the right piece is 36, `no sandbox: sandbox_kernel_too_old` is 33 cells and the mode
    // word `mode ask` 8 more with a separator: the name goes, the head and the mode stay.
    let rule = rule_row(&opened(40, 12, Some(unconfined())));
    assert!(rule.contains("no sandbox · mode ask"), "{rule:?}");
    assert!(!rule.contains("sandbox_kernel_too_old"), "{rule:?}");
    // 20 columns: the room is 16, `no sandbox` is 10 and the bare mode word `ask` with its separator is 6: both fit.
    let narrow = rule_row(&opened(20, 3, Some(unconfined())));
    assert!(narrow.contains("no sandbox · ask"), "{narrow:?}");
}

#[test]
fn a_row_too_narrow_for_both_keeps_the_sandbox_and_drops_the_mode_word() {
    let mut s = opened(20, 3, Some(unconfined()));
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: ApprovalMode::Edits,
        },
    );
    let rule = rule_row(&s);
    assert!(rule.contains("no sandbox ─"), "{rule:?}");
    assert!(!rule.contains("edits"), "{rule:?}");
}

#[test]
fn a_turn_running_does_not_push_the_words_off_the_rule() {
    let mut s = opened(40, 12, Some(unconfined()));
    type_text(&mut s, "x");
    enter(&mut s);
    let rule = rule_row(&s);
    assert!(rule.contains("no sandbox"), "{rule:?}");
}

#[test]
fn a_question_on_the_rule_is_whole_and_the_words_take_what_it_leaves() {
    let mut s = opened(60, 4, Some(unconfined()));
    type_text(&mut s, "x");
    enter(&mut s);
    event(
        &mut s,
        UiEvent::ApprovalRequested {
            id: 1,
            tool: "shell".to_owned(),
            ask: Ask::Command {
                command: "ls".to_owned(),
                folder: None,
            },
            always: None,
            guard: None,
        },
    );
    let rule = rule_row(&s);
    assert!(rule.chars().count() <= 60, "{rule:?}");
    assert!(rule.contains("ls"), "the question is whole: {rule:?}");
}

#[test]
fn the_event_is_a_line_of_the_replay_log_and_reads_back() {
    for shown in [SandboxShown::Quiet, unconfined(), refused()] {
        let event = UiEvent::SandboxIs {
            shown: shown.clone(),
        };
        let line = serde_json::to_string(&event).expect("encodes");
        assert!(line.contains("\"event\":\"sandbox_is\""), "{line}");
        let back: UiEvent = serde_json::from_str(&line).expect("decodes");
        assert_eq!(back, event);
    }
}
