//! `/compact` and the compaction row as the UI holds them: a compaction is a turn to the composer (it queues, Esc stops it,
//! the status line names what it waits for), what it asks of the chat is `Effect::Compact`, and when it is done the
//! transcript gets one row, and the status line forgets the count and the warmth it showed (they described the history
//! before) by the host's [`UiEvent::ContextUnknown`], not by the row. Through [`reduce`], with no terminal.

use super::super::*;
use super::{committed, enter, event, screen, state, type_text};
use crate::event::WaitKind;

/// A state with a header, a counted context and a warm last request, the rows read.
fn counted() -> State {
    let mut s = state(100, 24);
    event(
        &mut s,
        UiEvent::Opened {
            model: "qwen3.8-27b q4".to_owned(),
            engine: "bloomery".to_owned(),
            folder: "~/work".to_owned(),
            held: Held::Empty,
        },
    );
    event(
        &mut s,
        UiEvent::Context {
            used: Tokens(44_000),
            window: Some(Tokens(131_072)),
            images: 0,
        },
    );
    type_text(&mut s, "q");
    enter(&mut s);
    event(
        &mut s,
        UiEvent::Usage {
            reused: Some(Tokens(41_200)),
            reread: Some(Tokens(312)),
            verdict: Some(UiVerdict::Met),
        },
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    committed(&mut s);
    s
}

/// The status line: the last row of the screen.
fn status(s: &State) -> String {
    screen(s).0.last().cloned().unwrap_or_default()
}

/// The compaction the chat starts after `/compact`: its turn shown, the wait for the summary named.
fn running(s: &mut State) {
    event(s, UiEvent::TurnStarted);
    event(
        s,
        UiEvent::Wait {
            kind: WaitKind::Summary,
            since: Mono(0),
        },
    );
}

#[test]
fn compact_asks_the_chat_for_a_summary_and_says_nothing_itself() {
    let mut s = counted();
    type_text(&mut s, "/compact");
    assert_eq!(
        enter(&mut s),
        [Effect::Compact],
        "an idle chat is asked for a compaction"
    );
    assert!(s.composer.is_empty(), "the line was taken");
    assert!(
        !s.is_running(),
        "the chat shows the compaction's turn when it starts it, not the UI when it asks"
    );
    assert!(
        committed(&mut s).is_empty(),
        "no prompt echo, no row: the compaction row comes when the summary is written"
    );
}

#[test]
fn a_compaction_is_a_turn_that_queues_the_next_message_and_stops_with_escape() {
    let mut s = counted();
    running(&mut s);
    assert!(s.is_running(), "the compaction's turn is a running turn");
    assert!(
        screen(&s)
            .0
            .iter()
            .any(|row| row.contains("waiting: summary")),
        "the wait is named: {:?}",
        screen(&s).0
    );
    type_text(&mut s, "next");
    assert_eq!(
        enter(&mut s),
        [],
        "a message typed meanwhile is queued, as behind any turn: nothing is sent"
    );
    assert_eq!(
        s.mode.run().map(|run| run.queued.clone()),
        Some(vec![Queued::Message("next".to_owned())]),
        "and it waits in the queue"
    );
    assert_eq!(
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc))),
        [Effect::Interrupt],
        "escape asks the harness to stop it, as it stops a turn"
    );
    // The chat answers a stopped compaction with a refusal row: the queue comes back to the composer, unsent.
    let effects = event(
        &mut s,
        UiEvent::Refusal {
            reason: "compaction_stopped: the summary request was stopped".to_owned(),
            next_step: "nothing was changed; /compact asks again".to_owned(),
        },
    );
    assert_eq!(effects, [], "nothing is sent into a refusal");
    assert!(!s.is_running());
    let rows = committed(&mut s);
    assert!(
        rows.iter()
            .any(|row| row.starts_with("refused: compaction_stopped")),
        "{rows:?}"
    );
    assert_eq!(s.composer.text(), "next", "the message is back, unsent");
}

#[test]
fn a_compaction_puts_one_row_in_the_transcript_and_the_hosts_context_unknown_clears_the_count_and_the_warmth()
 {
    let mut s = counted();
    assert!(
        status(&s).ends_with("qwen3.8-27b q4 · 44k/131k ctx (33%) · 99% warm"),
        "before: {:?}",
        status(&s)
    );
    running(&mut s);
    event(
        &mut s,
        UiEvent::Compacted {
            turns: 9,
            summary: Some(Tokens(1_200)),
            read: Some(Tokens(41_200)),
            kept: KeptTurn::Answered,
        },
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let rows = committed(&mut s);
    // RE-PIN(2026-12-11, the review's S7): the row used to clear the count and the warmth itself, beside the host's own
    // clearing of the same figures; the host's `ContextUnknown` is now the one path, so the row alone leaves them as they
    // were. Derivation: `measured(None)` in the controller sends `ContextUnknown` with every compaction, and the
    // controller test `a_compaction_clears_the_meter_through_the_one_path` pins that it does. (FAIL-first: with the row
    // clearing them again, the first assertion below reads the model name alone.)
    assert!(
        status(&s).ends_with("qwen3.8-27b q4 · 44k/131k ctx (33%) · 99% warm"),
        "the row does not touch the meter: {:?}",
        status(&s)
    );
    event(&mut s, UiEvent::ContextUnknown);
    let at = rows
        .iter()
        .position(|row| row.starts_with("──┴"))
        .unwrap_or(rows.len());
    assert_eq!(
        rows.get(at + 1).map(String::as_str),
        Some("  ╰─ compacted 9 turns · 1.2k summary · read 41k"),
        "one rule and one row, the engine's counts: {rows:?}"
    );
    assert_eq!(
        rows.iter().filter(|row| row.starts_with("──┴")).count(),
        1,
        "once: {rows:?}"
    );
    assert!(
        status(&s).ends_with("qwen3.8-27b q4"),
        "the model stays; the count and the warmth described the history before: {:?}",
        status(&s)
    );
    event(
        &mut s,
        UiEvent::Context {
            used: Tokens(3_000),
            window: Some(Tokens(131_072)),
            images: 0,
        },
    );
    assert!(
        status(&s).ends_with("qwen3.8-27b q4 · 3.0k/131k ctx (2%)"),
        "the next request's count is shown as it comes: {:?}",
        status(&s)
    );
}

#[test]
fn a_compaction_row_waits_for_what_streamed_before_it() {
    let mut s = counted();
    running(&mut s);
    event(
        &mut s,
        UiEvent::Compacted {
            turns: 2,
            summary: None,
            read: None,
            kept: KeptTurn::Answered,
        },
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let rows = committed(&mut s);
    assert!(
        rows.iter().any(|row| row == "  ╰─ compacted 2 turns"),
        "a count the engine did not report is left out: {rows:?}"
    );
}

#[test]
fn a_compaction_that_kept_an_unfinished_turn_says_the_turn_has_no_answer_and_how_to_go_on() {
    let mut s = counted();
    running(&mut s);
    event(
        &mut s,
        UiEvent::Compacted {
            turns: 3,
            summary: Some(Tokens(900)),
            read: Some(Tokens(70_000)),
            kept: KeptTurn::Unfinished,
        },
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let rows = committed(&mut s);
    let at = rows
        .iter()
        .position(|row| row.starts_with("──┴"))
        .unwrap_or(rows.len());
    assert_eq!(
        rows.get(at + 1).map(String::as_str),
        Some("  ╰─ compacted 3 turns · 900 summary · read 70k")
    );
    assert_eq!(
        rows.get(at + 2).map(String::as_str),
        Some("     the last turn has no answer yet · send a message to go on"),
        "the kept turn has no answer: the row says so and names the next step: {rows:?}"
    );
}

#[test]
fn a_path_with_no_count_shows_no_context_where_the_last_one_showed_one() {
    let mut s = counted();
    assert!(
        status(&s).contains("44k/131k ctx (33%)"),
        "before: {:?}",
        status(&s)
    );
    event(&mut s, UiEvent::ContextUnknown);
    assert!(
        !status(&s).contains("ctx") && !status(&s).contains("warm"),
        "the count and the warmth were another path's or an older request's: {:?}",
        status(&s)
    );
    assert!(
        status(&s).contains("qwen3.8-27b q4"),
        "the rest of the status line stays: {:?}",
        status(&s)
    );
}
