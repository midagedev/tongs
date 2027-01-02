use super::super::*;
use super::{committed, enter, event, screen, state, type_text};
use crate::event::{Ask, CommandWrites, Held};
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
            all_allowed: true,
        },
    );
    if let Some(shown) = shown {
        event(&mut s, UiEvent::SandboxIs { shown });
    }
    committed(&mut s);
    s
}

#[test]
fn the_large_opening_stands_only_where_it_has_room_and_is_wanted() {
    let large = |cols: u16, rows: u16, show: Show| {
        let mut s = state(cols, rows);
        event(&mut s, UiEvent::ShowIs { show });
        let facts = StartFacts {
            version: "1.2.3".to_owned(),
            address: "127.0.0.1:8080".to_owned(),
            window: None,
            mode: Some(ApprovalMode::Ask),
            writes: CommandWrites::Anywhere,
        };
        event(&mut s, UiEvent::StartsWith { facts });
        event(
            &mut s,
            UiEvent::Opened {
                model: "qwen-27b".to_owned(),
                engine: "bloomery".to_owned(),
                folder: "~/work".to_owned(),
                held: Held::Empty,
            },
        );
        let rows = committed(&mut s).join("\n");
        assert!(rows.contains("qwen-27b"), "{cols}x{rows}");
        rows.contains("server  bloomery")
    };
    for (cols, rows, wanted) in [
        (64, 24, true),
        (200, 60, true),
        (63, 24, false),
        (64, 23, false),
    ] {
        assert_eq!(large(cols, rows, Show::default()), wanted, "{cols}x{rows}");
    }
    let hidden = Show::default().set(ShowKey::Splash, "false").unwrap();
    assert!(!large(100, 30, hidden), "the drawing was chosen away");
}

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
fn a_wide_row_has_the_name() {
    let rule = rule_row(&opened(100, 30, Some(unconfined())));
    assert!(
        rule.contains("no sandbox: sandbox_kernel_too_old ─"),
        "{rule:?}"
    );
    assert!(
        rule.ends_with(" ─"),
        "the words sit at the rule's right end: {rule:?}"
    );
    let refusal = rule_row(&opened(100, 30, Some(refused())));
    assert!(
        refusal.contains("sandbox refused: sandbox_nested ─"),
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
    let wide = rule_row(&opened(
        100,
        30,
        Some(SandboxShown::Unconfined {
            reason: NAME.to_owned(),
        }),
    ));
    assert!(wide.contains(&format!("no sandbox: {NAME} ─")), "{wide:?}");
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
    let rule = rule_row(&opened(40, 7, Some(unconfined())));
    assert!(rule.contains("no sandbox · mode ask"), "{rule:?}");
    assert!(!rule.contains("sandbox_kernel_too_old"), "{rule:?}");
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
            all_allowed: true,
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
