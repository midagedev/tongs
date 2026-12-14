//! The composer lent to the person's editor, the editor's outcomes in the composer, and the notices that call the person
//! back to a window they left: through [`reduce`], with no terminal.

use super::super::*;
use super::{at, committed, delta, enter, event, screen, state, type_text};
use crate::approval::{ARM_MS, Arm};
use crate::event::Ask;
use crate::msg::Decision;

/// `text` typed in a new UI, then Ctrl-G: the UI and what the key asked for.
fn lent(text: &str) -> (State, Vec<Effect>) {
    let mut s = state(60, 14);
    type_text(&mut s, text);
    let effects = reduce(&mut s, Msg::Key(Key::ctrl('g')));
    (s, effects)
}

/// A shell call that asks to run, as the core says it.
fn card_event() -> UiEvent {
    UiEvent::ApprovalRequested {
        id: 7,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "cargo test".to_owned(),
            folder: None,
        },
        always: Some("this exact command".to_owned()),
        guard: None,
    }
}

/// A turn running: `go` sent.
fn running() -> State {
    let mut s = state(60, 14);
    type_text(&mut s, "go");
    enter(&mut s);
    s
}

fn edited(s: &mut State, edited: Edited) -> Vec<Effect> {
    event(s, UiEvent::Edited { edited })
}

fn text(s: &State) -> &str {
    s.composer.text()
}

#[test]
fn ctrl_g_gives_the_editor_the_composer_s_text_and_sends_nothing() {
    let (s, effects) = lent("draft one");
    assert_eq!(
        effects,
        [Effect::OpenEditor {
            text: "draft one".to_owned()
        }],
        "the text as typed goes to the editor, and nothing is sent"
    );
    assert_eq!(
        text(&s),
        "draft one",
        "the composer keeps it until the editor says"
    );
    let (_, empty) = lent("");
    assert_eq!(
        empty,
        [Effect::OpenEditor {
            text: String::new()
        }],
        "an empty composer opens an empty file"
    );
}

#[test]
fn the_composer_takes_no_key_no_paste_and_no_second_editor_while_it_is_lent() {
    let (mut s, _) = lent("draft");
    for (what, msg) in [
        ("a letter", Msg::Key(Key::char('x'))),
        ("Enter", Msg::Key(Key::plain(KeyCode::Enter))),
        ("Ctrl-G", Msg::Key(Key::ctrl('g'))),
        (
            "a paste",
            Msg::Paste {
                text: "more".to_owned(),
            },
        ),
    ] {
        assert!(
            reduce(&mut s, msg).is_empty(),
            "{what} while the editor has the composer asks for nothing: it is the editor's"
        );
    }
    assert_eq!(text(&s), "draft", "and changes nothing");
}

#[test]
fn what_the_editor_saved_replaces_the_text_the_caret_is_at_its_end_and_enter_is_what_sends() {
    let (mut s, _) = lent("draft");
    let back = edited(
        &mut s,
        Edited::Text {
            text: "one\ntwo".to_owned(),
        },
    );
    assert!(
        back.iter()
            .all(|effect| !matches!(effect, Effect::Submit { .. })),
        "the text coming back is not sent: {back:?}"
    );
    assert_eq!(text(&s), "one\ntwo", "the composer holds what was saved");
    type_text(&mut s, "!");
    assert_eq!(
        text(&s),
        "one\ntwo!",
        "the caret is at the end, and the composer is the person's again"
    );
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "one\ntwo!".to_owned()
        }],
        "Enter sends it, once"
    );
}

#[test]
fn a_text_that_comes_back_as_a_command_line_is_a_command_only_on_enter() {
    let (mut s, _) = lent("x");
    let back = edited(
        &mut s,
        Edited::Text {
            text: "/quit".to_owned(),
        },
    );
    assert!(
        back.is_empty(),
        "the editor's return runs no command: {back:?}"
    );
    assert_eq!(text(&s), "/quit");
    assert_eq!(enter(&mut s), [Effect::Quit], "Enter runs it");
}

#[test]
fn an_unchanged_return_leaves_the_composer_as_it_was_and_a_kept_one_says_why_by_name() {
    let (mut s, _) = lent("keep me");
    assert!(edited(&mut s, Edited::Unchanged).is_empty());
    assert_eq!(text(&s), "keep me", "unchanged");
    reduce(&mut s, Msg::Key(Key::ctrl('g')));
    edited(
        &mut s,
        Edited::Kept {
            reason: "edit_empty: the file the editor saved is empty".to_owned(),
            next_step: "the composer keeps its text".to_owned(),
        },
    );
    assert_eq!(text(&s), "keep me", "kept: the composer never loses text");
    let rows = committed(&mut s).join("\n");
    assert!(
        rows.contains("edit_empty") && rows.contains("the composer keeps its text"),
        "the transcript names what happened and the next step:\n{rows}"
    );
    type_text(&mut s, "!");
    assert_eq!(
        text(&s),
        "keep me!",
        "and the composer is the person's again"
    );
}

#[test]
fn a_kept_return_beside_a_running_turn_does_not_end_the_turn() {
    // A refusal event ends a turn (the core's refusal of a request); the editor's outcome is the composer's, not the
    // turn's.
    let mut s = running();
    event(&mut s, delta("streaming"));
    reduce(&mut s, Msg::Key(Key::ctrl('g')));
    edited(
        &mut s,
        Edited::Kept {
            reason: "editor_failed: ed ended with status 1".to_owned(),
            next_step: "the composer keeps its text".to_owned(),
        },
    );
    assert!(s.mode.run().is_some(), "the turn still runs");
    let (rows, _) = screen(&s);
    assert!(
        rows.iter().any(|row| row.contains("working")
            || row.contains("waiting")
            || row.contains("streaming")),
        "and still shows: {rows:?}"
    );
}

#[test]
fn an_edited_event_with_no_editor_out_does_nothing() {
    let mut s = state(60, 12);
    type_text(&mut s, "mine");
    assert!(
        edited(
            &mut s,
            Edited::Text {
                text: "stray".to_owned()
            }
        )
        .is_empty()
    );
    assert_eq!(text(&s), "mine", "a stray return changes nothing");
}

#[test]
fn a_composer_that_changed_while_it_was_lent_keeps_both_texts() {
    // A message queued behind the running turn goes back to the composer when the turn is stopped, while the editor
    // has the (then empty) composer: the edited text goes after it, on a line of its own.
    let mut s = running();
    type_text(&mut s, "later");
    enter(&mut s);
    assert_eq!(
        s.mode.run().map(|run| run.queued.len()),
        Some(1),
        "one message waits behind the turn"
    );
    reduce(&mut s, Msg::Key(Key::ctrl('g')));
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(
        text(&s),
        "later",
        "the stopped turn gave the queue back to the composer"
    );
    edited(
        &mut s,
        Edited::Text {
            text: "edited".to_owned(),
        },
    );
    assert_eq!(
        text(&s),
        "later\nedited",
        "both are kept, the editor's after"
    );
}

#[test]
fn ctrl_g_with_a_card_waiting_or_a_list_open_opens_no_editor_and_says_why_by_name() {
    let mut s = running();
    event(&mut s, card_event());
    committed(&mut s);
    assert!(
        reduce(&mut s, Msg::Key(Key::ctrl('g'))).is_empty(),
        "no editor opens on a card"
    );
    let rows = committed(&mut s).join("\n");
    assert!(
        rows.contains("edit_unavailable") && rows.contains("waiting for your answer"),
        "the card case is named:\n{rows}"
    );
    let mut t = state(60, 14);
    reduce(&mut t, Msg::Key(Key::ctrl('t')));
    committed(&mut t);
    assert!(
        reduce(&mut t, Msg::Key(Key::ctrl('g'))).is_empty(),
        "nor in the tree"
    );
    assert!(
        committed(&mut t).join("\n").contains("the tree is open"),
        "the overlay case is named"
    );
}

#[test]
fn a_card_that_came_up_while_the_editor_was_out_counts_its_arming_from_the_return() {
    // The card shows at 1000 while the editor has the terminal; the person leaves it at 5000. A key right after must not
    // decide: the arming instant is the return, as it is a card's showing.
    let mut s = running();
    reduce(&mut s, Msg::Tick { at: Mono(500) });
    reduce(&mut s, Msg::Key(Key::ctrl('g')));
    reduce(&mut s, Msg::Tick { at: Mono(1_000) });
    event(&mut s, card_event());
    reduce(&mut s, Msg::Tick { at: Mono(5_000) });
    {
        let (card, _) = s.mode.run().and_then(Run::card).expect("the card is up");
        assert_eq!(
            card.arm,
            Arm::Armed,
            "by the clock the card armed while the editor was out"
        );
    }
    edited(&mut s, Edited::Unchanged);
    let (card, _) = s.mode.run().and_then(Run::card).expect("the card is up");
    assert_eq!(
        (card.arm, card.since),
        (Arm::Arming, Mono(5_000)),
        "it counts from the return"
    );
    assert!(
        reduce(&mut s, Msg::Key(Key::char('y'))).is_empty(),
        "the key that comes with the return decides nothing"
    );
    reduce(
        &mut s,
        Msg::Tick {
            at: Mono(5_000 + ARM_MS - 1),
        },
    );
    assert!(
        reduce(&mut s, Msg::Key(Key::char('y'))).is_empty(),
        "still arming one ms short"
    );
    reduce(
        &mut s,
        Msg::Tick {
            at: Mono(5_000 + ARM_MS),
        },
    );
    assert_eq!(
        reduce(&mut s, Msg::Key(Key::char('y'))),
        [Effect::Decide {
            id: 7,
            decision: Decision::AllowOnce
        }],
        "and at the arming instant after the return the card decides"
    );
}

#[test]
fn the_edit_command_opens_the_editor_on_an_empty_file_and_lends_the_composer() {
    let mut s = state(60, 12);
    type_text(&mut s, "/edit");
    assert_eq!(
        enter(&mut s),
        [Effect::OpenEditor {
            text: String::new()
        }],
        "the line that ran the command is gone, and the file is empty"
    );
    assert!(
        reduce(&mut s, Msg::Key(Key::char('x'))).is_empty() && text(&s).is_empty(),
        "the composer is lent, as with the key"
    );
    edited(
        &mut s,
        Edited::Text {
            text: "from the file".to_owned(),
        },
    );
    assert_eq!(text(&s), "from the file");
}

/// The effects of `event_` that are notices.
fn notices(effects: &[Effect]) -> Vec<Notice> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Notice(notice) => Some(*notice),
            Effect::Bell
            | Effect::Submit { .. }
            | Effect::Shell { .. }
            | Effect::SwitchEngine { .. }
            | Effect::Edit { .. }
            | Effect::Interrupt
            | Effect::Decide { .. }
            | Effect::OpenTree
            | Effect::SwitchTo { .. }
            | Effect::Resume { .. }
            | Effect::ListSessions
            | Effect::ListMcp
            | Effect::ListMemory
            | Effect::EditTodo { .. }
            | Effect::ListSkills
            | Effect::ListHooks
            | Effect::TrustProjectHooks { .. }
            | Effect::UntrustProjectHooks
            | Effect::ListStats
            | Effect::ListConfig
            | Effect::Set { .. }
            | Effect::ListFiles
            | Effect::NewSession
            | Effect::Compact
            | Effect::Copy { .. }
            | Effect::OpenEditor { .. }
            | Effect::CycleMode
            | Effect::SetMode { .. }
            | Effect::Redraw
            | Effect::Quit => None,
        })
        .collect()
}

/// A turn that ends, in a UI whose window `focus` says (`None`: no report at all, as a terminal without focus
/// reporting).
fn turn_end(focus: Option<bool>) -> Vec<Notice> {
    let mut s = running();
    if let Some(focused) = focus {
        reduce(&mut s, Msg::Focus { focused });
    }
    notices(&event(&mut s, UiEvent::TurnEnded { stop: Stop::Done }))
}

/// An approval card that shows, in a UI whose window `focus` says.
fn card_shows(focus: Option<bool>) -> Vec<Notice> {
    let mut s = running();
    if let Some(focused) = focus {
        reduce(&mut s, Msg::Focus { focused });
    }
    notices(&event(&mut s, card_event()))
}

#[test]
fn a_turn_ends_and_a_card_shows_each_call_the_person_back_only_when_the_window_is_out_of_focus() {
    // The cells of (focus x event): focus unknown (no report) is in focus, and rings nothing.
    for (focus, what) in [
        (None, "focus unknown"),
        (Some(true), "in focus"),
        (Some(false), "out of focus"),
    ] {
        let rings = focus == Some(false);
        assert_eq!(
            turn_end(focus),
            if rings {
                vec![Notice::TurnEnded]
            } else {
                Vec::new()
            },
            "{what}: a turn's end"
        );
        assert_eq!(
            card_shows(focus),
            if rings {
                vec![Notice::ApprovalNeeded]
            } else {
                Vec::new()
            },
            "{what}: a card shows"
        );
    }
}

#[test]
fn the_editor_s_return_reads_the_window_as_seen_until_the_next_focus_report() {
    // Focus reports are off while the editor is out: a window last reported lost is not known to be lost at the return.
    // The control is the same turn with no editor: it rings.
    let control = {
        let mut s = running();
        reduce(&mut s, Msg::Focus { focused: false });
        notices(&event(&mut s, UiEvent::TurnEnded { stop: Stop::Done }))
    };
    assert_eq!(
        control,
        vec![Notice::TurnEnded],
        "premise: a lost window rings"
    );
    let mut s = running();
    reduce(&mut s, Msg::Focus { focused: false });
    reduce(&mut s, Msg::Key(Key::ctrl('g')));
    edited(&mut s, Edited::Unchanged);
    assert_eq!(
        notices(&event(&mut s, UiEvent::TurnEnded { stop: Stop::Done })),
        Vec::<Notice>::new(),
        "after the editor the window is seen: nothing rings"
    );
    let mut s = running();
    reduce(&mut s, Msg::Key(Key::ctrl('g')));
    edited(&mut s, Edited::Unchanged);
    reduce(&mut s, Msg::Focus { focused: false });
    assert_eq!(
        notices(&event(&mut s, UiEvent::TurnEnded { stop: Stop::Done })),
        vec![Notice::TurnEnded],
        "and the next report that says it is lost is believed"
    );
}

#[test]
fn a_card_rings_once_while_the_person_is_away_and_again_after_a_turn_end_or_regained_focus() {
    let second_card = || UiEvent::ApprovalRequested {
        id: 8,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "ls".to_owned(),
            folder: None,
        },
        always: None,
        guard: None,
    };
    let mut s = running();
    reduce(&mut s, Msg::Focus { focused: false });
    assert_eq!(
        notices(&event(&mut s, card_event())),
        [Notice::ApprovalNeeded],
        "the first card rings"
    );
    at(&mut s, ARM_MS);
    reduce(&mut s, Msg::Key(Key::char('y')));
    assert_eq!(
        notices(&event(&mut s, second_card())),
        Vec::<Notice>::new(),
        "the next card of the same turn, the window still out of focus, is quiet"
    );
    reduce(&mut s, Msg::Focus { focused: false });
    assert_eq!(
        notices(&event(&mut s, UiEvent::TurnEnded { stop: Stop::Done })),
        [Notice::TurnEnded],
        "the turn's end rings (a second loss report forgot nothing)"
    );
    type_text(&mut s, "again");
    enter(&mut s);
    assert_eq!(
        notices(&event(&mut s, card_event())),
        [Notice::ApprovalNeeded],
        "after a turn's end the first card of the next turn rings again"
    );
    at(&mut s, 10_000 + ARM_MS);
    reduce(&mut s, Msg::Key(Key::char('y')));
    reduce(&mut s, Msg::Focus { focused: true });
    assert_eq!(
        notices(&event(&mut s, second_card())),
        Vec::<Notice>::new(),
        "back in focus nothing rings"
    );
    reduce(&mut s, Msg::Focus { focused: false });
    reduce(&mut s, Msg::Key(Key::char('y')));
    assert_eq!(
        notices(&event(&mut s, card_event())),
        [Notice::ApprovalNeeded],
        "focus regained and lost again: the next card rings"
    );
}

#[test]
fn a_notice_is_no_key_feedback_and_the_bell_of_a_key_stays_a_bell() {
    let mut s = state(60, 12);
    assert_eq!(
        reduce(&mut s, Msg::Key(Key::ctrl('y'))),
        [Effect::Bell],
        "a copy with nothing to copy rings the key's bell, not a notice"
    );
}

#[test]
fn a_refusal_that_ends_a_turn_calls_the_person_back_like_any_turn_end() {
    let mut s = running();
    reduce(&mut s, Msg::Focus { focused: false });
    let effects = event(
        &mut s,
        UiEvent::Refusal {
            reason: "run_failed: x".to_owned(),
            next_step: "try again".to_owned(),
        },
    );
    assert_eq!(
        notices(&effects),
        [Notice::TurnEnded],
        "a refusal that ends a turn ends it"
    );
}
