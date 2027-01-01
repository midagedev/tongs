use super::super::*;
use super::{committed, delta, enter, event, state, type_text};
use crate::composer::KeyUse;
use crate::msg::Mods;

#[test]
fn model_before_a_header_is_refused_and_the_line_stays_in_the_composer() {
    let mut s = state(80, 12);
    type_text(&mut s, "/model");
    let effects = enter(&mut s);
    assert!(
        effects.is_empty(),
        "nothing is asked of the host: {effects:?}"
    );
    assert_eq!(
        s.composer.text(),
        "/model",
        "a refused line stays exactly as typed (docs/commands.md: a refused line stays in the composer)"
    );
    let rows = committed(&mut s).join("\n");
    assert!(
        rows.contains("no session is open yet"),
        "the refusal is named:\n{rows}"
    );
}

#[test]
fn model_after_a_header_is_used_and_leaves_the_composer() {
    let mut s = state(80, 12);
    event(
        &mut s,
        UiEvent::Opened {
            model: "m".to_owned(),
            engine: "e".to_owned(),
            folder: "~/f".to_owned(),
            held: crate::event::Held::Empty,
        },
    );
    committed(&mut s);
    type_text(&mut s, "/model");
    enter(&mut s);
    assert!(
        s.composer.is_empty(),
        "an answered command leaves the composer"
    );
}

#[test]
fn a_queue_given_back_does_not_put_the_unsent_draft_in_the_history() {
    let mut s = state(60, 12);
    type_text(&mut s, "go");
    enter(&mut s);
    type_text(&mut s, "later");
    enter(&mut s);
    type_text(&mut s, "unsent draft");
    event(&mut s, delta("x"));
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(
        s.composer.text(),
        "later\nunsent draft",
        "both are back, the queue first"
    );
    s.composer.clear();
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
    assert_eq!(
        s.composer.text(),
        "later",
        "the newest history entry is the last message used, not the draft that was never sent"
    );
}

#[test]
fn a_stop_landing_while_a_search_is_open_returns_the_queue_before_the_restored_draft_and_loses_nothing()
 {
    let mut s = state(60, 12);
    type_text(&mut s, "go");
    enter(&mut s);
    type_text(&mut s, "later");
    enter(&mut s);
    type_text(&mut s, "unsent draft");
    reduce(&mut s, Msg::Key(Key::ctrl('r')));
    type_text(&mut s, "lat");
    assert!(s.composer.is_searching(), "the search is open");
    assert_eq!(
        s.composer.text(),
        "later",
        "and shows the queued message it found, which is not the draft"
    );
    event(&mut s, delta("x"));
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert!(
        !s.composer.is_searching(),
        "the search ended as Esc ends it"
    );
    assert_eq!(
        s.composer.text(),
        "later\nunsent draft",
        "the queue is back in front of the draft the search covered: nothing is lost and the match is not taken for the draft"
    );
}

#[test]
fn up_and_down_are_keys_that_recall_and_a_host_counts_them_as_changing_the_text() {
    for code in [KeyCode::Up, KeyCode::Down] {
        let key = Key::plain(code);
        assert_eq!(
            key_use(key),
            Some(KeyUse::Recalls),
            "{code:?} walks the history"
        );
        assert!(
            State::recalls(key),
            "{code:?} may change the text where it lands, so a held one counts"
        );
        assert!(
            !State::edits(key),
            "{code:?} is no typing or sending: a list it is held for moves by it"
        );
    }
    for code in [KeyCode::Left, KeyCode::Right, KeyCode::Home, KeyCode::End] {
        let key = Key::plain(code);
        assert_eq!(
            key_use(key),
            Some(KeyUse::Moves),
            "{code:?} moves the caret"
        );
        assert!(
            !State::edits(key) && !State::recalls(key),
            "{code:?} changes no text"
        );
    }
}

#[test]
fn enter_sends_by_the_composers_table_and_nothing_else_does() {
    let mut s = state(80, 24);
    type_text(&mut s, "hi");
    for (key, sends) in [
        (Key::plain(KeyCode::Enter), true),
        (
            Key {
                code: KeyCode::Enter,
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            },
            false,
        ),
        (Key::ctrl('j'), false),
        (Key::char('x'), false),
    ] {
        assert_eq!(
            s.sends(key),
            sends && key_use(key) == Some(KeyUse::Sends),
            "{key:?}: `State::sends` is the table's Sends and the screen's say"
        );
        assert_eq!(s.sends(key), sends, "{key:?}");
    }
}

#[test]
fn an_interrupt_key_interrupts_only_while_a_turn_runs_and_the_composer_has_the_keys() {
    let mut s = state(80, 24);
    for key in [Key::plain(KeyCode::Esc), Key::ctrl('c')] {
        assert!(!s.interrupts(key), "{key:?}: nothing runs");
    }
    type_text(&mut s, "go");
    enter(&mut s);
    for key in [Key::plain(KeyCode::Esc), Key::ctrl('c')] {
        assert!(s.interrupts(key), "{key:?}: a turn runs");
    }
    assert!(!s.interrupts(Key::char('c')), "a letter interrupts nothing");
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    assert!(
        !s.interrupts(Key::plain(KeyCode::Esc)),
        "with an overlay up the key is the overlay's"
    );
}

#[test]
fn a_draft_under_a_recalled_command_waits_for_the_person_s_next_key_when_a_row_closes_the_menu() {
    let mut s = state(60, 14);
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: crate::permission::ApprovalMode::Edits,
            all_allowed: false,
        },
    );
    type_text(&mut s, "/mode");
    enter(&mut s);
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
    type_text(&mut s, "draft");
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
    enter(&mut s);
    assert!(
        s.menu.is_some() && s.composer.is_empty(),
        "the menu has the keys"
    );
    event(
        &mut s,
        UiEvent::Refusal {
            reason: "r".to_owned(),
            next_step: "n".to_owned(),
        },
    );
    assert!(
        s.menu.is_none() && s.composer.is_empty(),
        "a row closed the menu"
    );
    assert!(
        enter(&mut s).is_empty(),
        "the Enter meant for the menu sends nothing"
    );
    assert_eq!(s.composer.text(), "draft");
}

#[test]
fn a_prompt_that_undo_brought_back_is_not_joined_to_the_draft_under_it() {
    let mut s = state(60, 14);
    type_text(&mut s, "sent");
    enter(&mut s);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    type_text(&mut s, "draft");
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
    type_text(&mut s, "!");
    reduce(&mut s, Msg::Key(Key::ctrl('z')));
    assert_eq!(s.composer.text(), "sent");
    assert!(s.leave(), "the draft was not sent");
    assert_eq!(s.composer.text(), "draft");
}

#[test]
fn a_text_that_equals_an_old_prompt_is_the_person_s_own_when_they_typed_it() {
    let mut s = state(60, 14);
    type_text(&mut s, "go");
    enter(&mut s);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    type_text(&mut s, "go on");
    enter(&mut s);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    type_text(&mut s, "draft");
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
    for _ in 0..3 {
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Backspace)));
    }
    assert_eq!(s.composer.text(), "go");
    s.leave();
    let kept = s.composer.text();
    assert!(kept.contains("go") && kept.contains("draft"), "{kept}");
}
