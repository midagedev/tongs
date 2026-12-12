#![cfg(test)]
//! An answer that ends with `stop` and holds no text and no call (design §6.3): it is kept off the path as an `empty`
//! entry, the turn is asked once more after a `note` entry that says so, and a second empty answer in the turn ends the
//! run. Nothing of the empty answer, its reasoning included, is in the request that asks again.

use std::sync::Arc;

use serde_json::json;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NOTE_LEAD, NoteKind, Reask};
use tongs_core::events::{Event, TurnEnd};
use tongs_core::facts::Tenancy;
use tongs_core::run::{Limits, RunError, SessionSpec, Stop, UnreadableMark, UserInput};
use tongs_core::tools::AllowAll;
use tongs_core::units::Tokens;

use super::support::{
    End, Rig, Step, TempDir, connect, drain, http, kinds, rig, server_error, tool_spec, verdicts,
    wait_for, within,
};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

fn go() -> CancellationToken {
    CancellationToken::new()
}

/// The answer the defect was measured on: the model reasoned, then ended its turn with `stop`, no text and no call.
pub(super) fn silent() -> Step {
    Step::reply(&[])
        .reasoning(&["a long plan, ", "and no answer"])
        .usage(40, 0)
        .completion(18)
}

/// The text of the one note the re-ask is sent after.
pub(super) fn note_text() -> String {
    format!(
        "{NOTE_LEAD}your last answer held neither text nor a tool call. Call a tool, or answer in text."
    )
}

/// The body of request `n` as the engine saw it.
fn body(rig: &Rig, n: usize) -> String {
    String::from_utf8(rig.engine.seen()[n].body.clone()).unwrap()
}

/// `TurnEnded`'s ends among `events`, in order.
fn ends(events: &[Event]) -> Vec<TurnEnd> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::TurnEnded { end, .. } = event {
                Some(end.clone())
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn a_first_answer_with_nothing_in_it_is_asked_again_once_and_the_run_goes_on() {
    let dir = TempDir::new("empty-then-call");
    dir.file("a.txt", "alpha\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        silent(),
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        Step::reply(&["Read."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 3),
        "the re-ask is a request of the run: three requests, the empty one counted"
    );

    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "policy",
            "user",
            "empty",
            "note",
            "assistant",
            "tool",
            "assistant"
        ],
        "the empty answer is kept off the path, the note on it"
    );
    let EntryBody::Empty(empty) = &entries[3].body else {
        panic!("an empty entry");
    };
    assert_eq!(
        empty.reask,
        Reask::Asked,
        "the journal says it was asked again"
    );
    assert_eq!(
        empty.answer.reasoning, "a long plan, and no answer",
        "what the server sent is kept"
    );
    assert_eq!(
        empty.usage.completion,
        Some(Tokens::new(18)),
        "what the attempt cost is in the journal"
    );
    assert!(empty.speed.is_some(), "the attempt's own speed is kept");
    assert_eq!(
        entries[3].parent, entries[4].parent,
        "the empty entry and the note hang off the same path entry: the user's"
    );
    let EntryBody::Note(note) = &entries[4].body else {
        panic!("a note entry");
    };
    assert_eq!(
        (note.note, note.text.as_str()),
        (NoteKind::Empty, note_text().as_str())
    );

    // Three requests, and the second is the first with the note after it: the note joins the user message it follows,
    // so the message count is the first's, nothing of the empty answer is in it, and everything before the user's text
    // is byte for byte the first request's.
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 3, "a request each");
    assert_eq!(
        seen[1].messages, seen[0].messages,
        "the note joined the last user message: no message was added and no empty assistant message was replayed"
    );
    let (first, second) = (body(&rig, 0), body(&rig, 1));
    let at = first
        .find(r#""content":"Read it.""#)
        .expect("the first request holds the prompt");
    assert!(
        second.starts_with(&first[..at]),
        "everything before the prompt is the first request's bytes"
    );
    assert!(
        second.contains(&format!(r#""content":"Read it.\n\n{}"#, note_text())),
        "the second request ends with the note: {second}"
    );
    assert!(
        !second.contains("a long plan") && !second.contains(r#""role":"assistant""#),
        "nothing of the empty answer is replayed, its reasoning included: {second}"
    );
    assert!(!first.contains(NOTE_LEAD), "the first request has no note");
    assert!(
        !body(&rig, 2).contains("a long plan"),
        "nor does any later request carry it"
    );
}

/// What a run announced of its first attempt's end, the empty note and its second attempt's start, in order.
fn announced(events: &[Event]) -> Vec<&'static str> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::TurnEnded { turn: 1, .. } = event {
                Some("turn 1 ended")
            } else if let Event::Noted {
                note: NoteKind::Empty,
                ..
            } = event
            {
                Some("the empty note")
            } else if let Event::TurnStarted { turn: 2 } = event {
                Some("turn 2 started")
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn each_attempt_is_announced_as_its_own_turn_with_its_own_figures_and_the_note_between_them()
{
    let rig = rig().build(vec![silent(), Step::reply(&["Fine."]).usage(60, 40)]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    session.prompt(typed("Say it."), go()).await.unwrap();
    let events = drain(&mut events);
    assert_eq!(
        ends(&events),
        [
            TurnEnd::Empty {
                reask: Reask::Asked
            },
            TurnEnd::Answered {
                finish: Some("stop".to_owned())
            },
        ]
    );
    let speeds = events
        .iter()
        .filter(|event| matches!(event, Event::TurnEnded { speed: Some(_), .. }))
        .count();
    assert_eq!(speeds, 2, "every attempt carries its own speed");
    assert_eq!(
        announced(&events),
        ["turn 1 ended", "the empty note", "turn 2 started"],
        "the turn that was empty ends, the note says what is asked, and the second request begins"
    );
}

#[tokio::test]
async fn an_empty_answer_after_a_tool_result_is_asked_again_with_the_note_as_a_message_of_its_own()
{
    let dir = TempDir::new("empty-after-tool");
    dir.file("a.txt", "alpha\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        silent(),
        Step::reply(&["Read."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 3));
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "policy",
            "user",
            "assistant",
            "tool",
            "empty",
            "note",
            "assistant"
        ]
    );
    let seen = rig.engine.seen();
    assert_eq!(
        seen[2].messages,
        seen[1].messages + 1,
        "after a tool message the note is one message more"
    );
    let (second, third) = (body(&rig, 1), body(&rig, 2));
    let closing = second
        .rfind(']')
        .expect("a request body holds its messages in an array");
    // The messages of the second request are a prefix of the third's: its bytes up to the array's end, then the note.
    assert!(
        third.starts_with(&second[..closing]),
        "the history before the note is byte for byte what the empty answer's request sent"
    );
    assert!(
        third.contains(&note_text()) && !third.contains("a long plan"),
        "the note ends the request and nothing of the empty answer is in it: {third}"
    );
}

#[tokio::test]
async fn two_empty_answers_in_a_turn_end_the_run_and_the_second_is_not_asked_again() {
    let rig = rig().build(vec![silent(), silent(), silent()]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Say it."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "asked once more and no more"
    );
    assert_eq!(
        rig.engine.left(),
        1,
        "the third step was not taken: the bound is one re-ask"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "empty", "note", "empty"]
    );
    let reasks: Vec<Reask> = entries
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Empty(empty) = &entry.body {
                Some(empty.reask)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(reasks, [Reask::Asked, Reask::Twice]);
    assert_eq!(
        end.last, entries[4],
        "the run ends on its second empty entry, which a host reads the end from"
    );
    assert_eq!(
        ends(&drain(&mut events)),
        [
            TurnEnd::Empty {
                reask: Reask::Asked
            },
            TurnEnd::Empty {
                reask: Reask::Twice
            }
        ]
    );
}

#[tokio::test]
async fn a_readable_answer_clears_the_re_ask_so_a_later_empty_answer_has_its_own() {
    let dir = TempDir::new("empty-apart");
    dir.file("a.txt", "alpha\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        silent(),
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        silent(),
        Step::reply(&["Read."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 4),
        "two empty answers a call apart are two misses, each asked again once"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "policy",
            "user",
            "empty",
            "note",
            "assistant",
            "tool",
            "empty",
            "note",
            "assistant"
        ]
    );
}

#[tokio::test]
async fn an_answer_with_text_and_no_call_is_not_asked_again() {
    let rig = rig().build(vec![Step::reply(&["Fine."]), Step::reply(&["never"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("How are you?"), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(rig.engine.left(), 1, "one request");
    let entries = rig.entries(session.id()).await;
    assert_eq!(kinds(&entries), ["header", "user", "assistant"]);
}

#[tokio::test]
async fn an_answer_that_ended_another_way_is_not_an_empty_answer_whatever_it_holds() {
    for finish in ["length", "content_filter"] {
        let rig = rig().build(vec![
            Step::reply(&[]).reasoning(&["thinking"]).finish(finish),
            Step::reply(&["never"]),
        ]);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        let end = session.prompt(typed("Go."), go()).await.unwrap();
        let entries = rig.entries(session.id()).await;
        if finish == "length" {
            // PIN(2026-12-13): a cut answer is asked to go on after a `length` note (design §6.3); before, the run
            // stopped `Length` after one request (red before this re-pin: `(EndTurn, 2)` against `(Length, 1)`). It is
            // still not the empty case: no `empty` entry and no `empty` note, the answer on the path.
            assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2), "finish {finish}");
            assert_eq!(rig.engine.left(), 0, "finish {finish}: the go-on request");
            assert_eq!(
                kinds(&entries),
                ["header", "user", "assistant", "note", "assistant"],
                "finish {finish}: the cut answer on the path, then the go-on"
            );
            assert!(
                entries.iter().any(|entry| matches!(
                    &entry.body,
                    EntryBody::Note(note) if note.note == NoteKind::Length
                )),
                "the note is the length note, not the empty one"
            );
        } else {
            assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1), "finish {finish}");
            assert_eq!(rig.engine.left(), 1, "finish {finish}: no second request");
            assert_eq!(
                kinds(&entries),
                ["header", "user", "assistant"],
                "finish {finish}: an answer on the path, as before"
            );
        }
    }
}

#[tokio::test]
async fn blank_space_is_no_text_and_an_empty_answer_with_it_is_asked_again() {
    let rig = rig().build(vec![
        Step::reply(&["\n", "  "]),
        Step::reply(&["Now: text."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "empty", "note", "assistant"]
    );
}

#[tokio::test]
async fn with_no_turn_left_an_empty_answer_is_not_asked_again_and_no_note_is_written() {
    // One turn: the empty answer used the run's only request, so nothing is asked again and no note is written.
    let one = Limits {
        turns: 1,
        ..Limits::default()
    };
    let rig = rig()
        .limits(one)
        .build(vec![silent(), Step::reply(&["never"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(rig.engine.left(), 1, "no second request");
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "empty"],
        "no note: the journal never says asked for a request that is not sent"
    );
    let EntryBody::Empty(empty) = &entries[2].body else {
        panic!("an empty entry");
    };
    assert_eq!(empty.reask, Reask::Barred);
}

#[tokio::test]
async fn the_re_ask_is_a_request_of_the_run_and_counts_toward_its_turns() {
    // Two turns: the re-ask is the second.
    let two = Limits {
        turns: 2,
        ..Limits::default()
    };
    let rig = rig()
        .limits(two)
        .build(vec![silent(), Step::reply(&["Fine."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "a limit of two turns holds the empty one and its re-ask"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "empty", "note", "assistant"]
    );
}

#[tokio::test]
async fn an_empty_answer_on_the_last_allowed_turn_ends_the_run_as_an_answer_with_no_call_does() {
    // A limit reached by a turn of calls leaves no room for a re-ask: the empty answer of the last allowed turn is the
    // end, not the turn limit.
    let dir = TempDir::new("empty-at-limit");
    dir.file("a.txt", "alpha\n");
    let two = Limits {
        turns: 2,
        ..Limits::default()
    };
    let rig = rig().limits(two).tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        silent(),
        Step::reply(&["never"]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert_eq!(rig.engine.left(), 1);
}

#[tokio::test]
async fn the_last_turn_after_the_limit_is_never_asked_again() {
    // The limit's last request asks for no call; an empty answer to it ends the run at the limit, as any answer to it does.
    let dir = TempDir::new("empty-limit-turn");
    dir.file("a.txt", "alpha\n");
    let one = Limits {
        turns: 1,
        ..Limits::default()
    };
    let rig = rig().limits(one).tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        silent(),
        Step::reply(&["never"]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::TurnLimit, 2));
    assert_eq!(rig.engine.left(), 1, "no request after the limit's own");
    let entries = rig.entries(session.id()).await;
    let EntryBody::Empty(empty) = &entries
        .last()
        .map(Arc::clone)
        .expect("the journal has entries")
        .body
        .clone()
    else {
        panic!("the run ends on its empty entry");
    };
    assert_eq!(empty.reask, Reask::Barred);
}

#[tokio::test]
async fn an_empty_answer_after_retried_requests_is_still_asked_again() {
    // The first attempt is refused with 429 and sent again; its answer is empty and is asked again; the re-ask is refused
    // with 503 once and sent again too.
    let rig = rig().build(vec![
        Step::refuse(http(429, "rate_limit_error", Some(0))),
        silent(),
        Step::refuse(http(503, "unavailable", Some(0))),
        Step::reply(&["Fine."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "a retry of a refusal is no turn: two requests were answered"
    );
    assert_eq!(
        rig.engine.seen().len(),
        4,
        "four attempts reached the engine"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "empty", "note", "assistant"]
    );
    let waits = drain(&mut events)
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::Waiting {
                    wait: tongs_core::events::Wait::Retry { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(waits, 2, "each refusal waited and went again");
}

#[tokio::test]
async fn a_lost_connection_on_the_re_ask_is_a_server_that_went_away_not_one_never_there() {
    // The empty answer is an answer: the engine is known to be there, so a connection lost on the re-ask is waited
    // for and sent again, as it is after any answer.
    let rig = rig().build(vec![
        silent(),
        Step::refuse(connect()),
        Step::reply(&["Fine."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
}

#[tokio::test]
async fn a_token_that_fires_while_the_re_ask_waits_ends_the_run_cancelled_with_the_note_on_the_path()
 {
    let rig = rig().build(vec![silent(), Step::hang(&[]), Step::reply(&["Fine."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let cancel = CancellationToken::new();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move { session.prompt(typed("Go."), cancel).await }
    });
    // The engine has the re-ask: the second request is seen and the step that hangs is taken.
    within(async {
        while rig.engine.seen().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    wait_for(&mut events, |event| {
        matches!(
            event,
            Event::Noted {
                note: NoteKind::Empty,
                ..
            }
        )
    })
    .await;
    cancel.cancel();
    let end = run.await.unwrap().unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 2));
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "empty", "note", "partial"],
        "the re-ask's cancelled answer is a partial, as any request's is"
    );
    assert_eq!(rig.engine.left(), 1, "no request after the cancel");
    // The path ends with the note, a place a run can go on from: the next call asks again with it.
    let end = session.resume_run(go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
}

/// Limits whose retries know bloomery's unreadable-call error.
fn marked() -> Limits {
    let mut limits = Limits::default();
    limits.retries.unreadable = Some(UnreadableMark::bloomery());
    limits
}

fn unreadable() -> End {
    End::Error(server_error(
        "server_error",
        "tool-call markup: unclosed arguments",
    ))
}

#[tokio::test]
async fn an_unreadable_answer_to_the_re_ask_fails_the_run_by_name_without_another_retry() {
    let dir = TempDir::new("empty-unreadable");
    dir.file("a.txt", "alpha\n");
    // Empty, asked again, and the re-ask is unreadable: the turn's one extra request is spent, so the run fails by name
    // and does not retry again.
    let rig = rig().limits(marked()).tools(Arc::new(AllowAll)).build(vec![
        silent(),
        Step::reply(&[]).ending(unreadable()),
        Step::reply(&["never"]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let error = session.prompt(typed("Read it."), go()).await.unwrap_err();
    assert!(matches!(error, RunError::Unreadable { .. }), "{error}");
    assert_eq!(rig.engine.left(), 1, "no third request");
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "policy", "user", "empty", "note", "refused"]
    );
}

#[tokio::test]
async fn an_empty_answer_to_the_retry_of_an_unreadable_one_ends_the_run_without_a_re_ask() {
    let dir = TempDir::new("unreadable-then-empty");
    dir.file("a.txt", "alpha\n");
    // Unreadable, retried, and the retry is empty: the extra request is spent, so the run ends on the empty answer.
    let rig = rig().limits(marked()).tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).ending(unreadable()),
        silent(),
        Step::reply(&["never"]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert_eq!(rig.engine.left(), 1, "no third request");
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "policy", "user", "refused", "empty"]
    );
    let EntryBody::Empty(empty) = &entries[4].body else {
        panic!("an empty entry");
    };
    assert_eq!(empty.reask, Reask::Barred);
}

/// A session of `scenario`, closed and opened again when `reopen` before its last prompt: the bodies of every request
/// the engine saw and the verdict of every answer the journal holds.
async fn replayed(reopen: bool, tools: bool) -> (Vec<String>, Vec<&'static str>) {
    let dir = TempDir::new("empty-reopen");
    dir.file("a.txt", "alpha\n");
    let steps = if tools {
        vec![
            Step::reply(&[])
                .call("c1", "read", &json!({"path": "a.txt"}))
                .usage(30, 0),
            Step::reply(&[]).reasoning(&["plan"]).usage(50, 30),
            Step::reply(&["Read."]).usage(70, 50),
            Step::reply(&["More."]).usage(90, 70),
        ]
    } else {
        vec![
            Step::reply(&[]).reasoning(&["plan"]).usage(30, 0),
            Step::reply(&["Fine."]).usage(40, 30),
            Step::reply(&["More."]).usage(60, 40),
        ]
    };
    let rig = rig()
        .reuse("live-append:1", Tenancy::Exclusive)
        .tools(Arc::new(AllowAll))
        .build(steps);
    let spec = if tools {
        tool_spec(&dir)
    } else {
        SessionSpec::new()
    };
    let session = rig.harness.new_session(spec).await.unwrap();
    session.prompt(typed("Read it."), go()).await.unwrap();
    let session = if reopen {
        let id = session.id();
        drop(session);
        rig.harness.open_session(&id).await.unwrap()
    } else {
        session
    };
    let end = session.prompt(typed("Again."), go()).await.unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    let bodies = (0..rig.engine.seen().len())
        .map(|n| body(&rig, n))
        .collect();
    let entries = rig.entries(session.id()).await;
    (bodies, verdicts(&entries))
}

#[tokio::test]
async fn a_reopened_session_sends_what_the_live_one_did_and_reads_the_same_floors() {
    for tools in [false, true] {
        let straight = replayed(false, tools).await;
        let reopened = replayed(true, tools).await;
        assert_eq!(
            straight.0, reopened.0,
            "tools {tools}: the requests after a reopen are the live session's, byte for byte"
        );
        assert_eq!(
            straight.1, reopened.1,
            "tools {tools}: the floor reads the empty answer's request as the live run did"
        );
        assert!(
            straight.1.contains(&"met"),
            "tools {tools}: the comparison is not empty: some verdict is met: {:?}",
            straight.1
        );
    }
}

#[tokio::test]
async fn the_re_ask_request_is_the_history_and_the_note_byte_for_byte_after_a_user_message() {
    let rig = rig().build(vec![silent(), Step::reply(&["Fine."])]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("Be terse."))
        .await
        .unwrap();
    session.prompt(typed("Say it."), go()).await.unwrap();
    assert_eq!(
        body(&rig, 0),
        r#"{"model":"m","stream":true,"stream_options":{"include_usage":true},"messages":[{"role":"system","content":"Be terse."},{"role":"user","content":"Say it."}]}"#
    );
    assert_eq!(
        body(&rig, 1),
        r#"{"model":"m","stream":true,"stream_options":{"include_usage":true},"messages":[{"role":"system","content":"Be terse."},{"role":"user","content":"Say it.\n\nContext from tongs, not from the user: your last answer held neither text nor a tool call. Call a tool, or answer in text."}]}"#,
        "the history before, the empty answer left out, and the note in the user message it follows"
    );
}

/// The bytes of request `n` from its first assistant message on: what follows the work folder's own text.
fn from_the_call(rig: &Rig, n: usize) -> String {
    let body = body(rig, n);
    let at = body
        .find(r#"{"role":"assistant""#)
        .expect("the request holds the call's assistant message");
    body[at..].to_owned()
}

#[tokio::test]
async fn the_re_ask_request_is_the_history_and_the_note_byte_for_byte_after_a_tool_result() {
    let dir = TempDir::new("empty-golden-tool");
    dir.file("a.txt", "alpha\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        silent(),
        Step::reply(&["Read."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.prompt(typed("Read it."), go()).await.unwrap();
    let history = r#"{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\":\"a.txt\"}"}}]},{"role":"tool","content":"a.txt (1 lines)\nalpha\n","tool_call_id":"c1"}"#;
    assert_eq!(from_the_call(&rig, 1), format!("{history}]}}"));
    assert_eq!(
        from_the_call(&rig, 2),
        format!(
            r#"{history},{{"role":"user","content":"{}"}}]}}"#,
            note_text()
        ),
        "the history before, byte for byte, and the note as a user message of its own"
    );
}
