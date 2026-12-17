#![cfg(test)]

use std::sync::Arc;

use serde_json::json;
use tongs_core::compaction::{Line, Upkeep};
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NOTE_LEAD, NoteKind, Reask};
use tongs_core::events::{Event, TurnEnd};
use tongs_core::facts::Tenancy;
use tongs_core::run::{Limits, RunError, SessionSpec, Stop, UnreadableMark, UserInput};
use tongs_core::tools::AllowAll;
use tongs_core::units::Tokens;
use tongs_core::wire::{ReasoningRule, WireProfile};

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

pub(super) fn silent() -> Step {
    Step::reply(&[])
        .reasoning(&["a long plan, ", "and no answer"])
        .usage(40, 0)
        .completion(18)
}

pub(super) fn note_text() -> String {
    format!(
        "{NOTE_LEAD}your last answer held neither text nor a tool call. Call a tool, or answer in text."
    )
}

fn body(rig: &Rig, n: usize) -> String {
    String::from_utf8(rig.engine.seen()[n].body.clone()).unwrap()
}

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
                reask: Reask::Asked,
                kept: false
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
                reask: Reask::Asked,
                kept: false
            },
            TurnEnd::Empty {
                reask: Reask::Twice,
                kept: false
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
    let end = session.resume_run(go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
}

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

async fn replayed(
    reopen: bool,
    tools: bool,
    thought: &'static str,
) -> (Vec<String>, Vec<&'static str>) {
    let dir = TempDir::new("empty-reopen");
    dir.file("a.txt", "alpha\n");
    let steps = if tools {
        vec![
            Step::reply(&[])
                .call("c1", "read", &json!({"path": "a.txt"}))
                .usage(30, 0),
            Step::reply(&[]).reasoning(&[thought]).usage(50, 30),
            Step::reply(&["Read."]).usage(70, 50),
            Step::reply(&["More."]).usage(90, 70),
        ]
    } else {
        vec![
            Step::reply(&[]).reasoning(&[thought]).usage(30, 0),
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
    for (tools, thought) in [
        (false, "plan"),
        (true, "plan"),
        (false, long_thought()),
        (true, long_thought()),
    ] {
        let straight = replayed(false, tools, thought).await;
        let reopened = replayed(true, tools, thought).await;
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

pub(super) fn long_thought() -> &'static str {
    Box::leak("a long plan; ".repeat(1_400).into_boxed_str())
}

fn cut_thought(thought: &'static str) -> Step {
    Step::reply(&[]).reasoning(&[thought]).usage(40, 0)
}

#[tokio::test]
async fn a_long_thought_that_ended_with_nothing_is_sent_back_whole_before_the_note() {
    let thought = long_thought();
    let rig = rig().build(vec![
        cut_thought(thought),
        Step::reply(&["Fine."]).usage(60, 40),
        Step::reply(&["More."]).usage(80, 60),
    ]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("Be terse."))
        .await
        .unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Say it."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "assistant", "note", "assistant"],
        "the thought is on the path, so a resumed session has it too"
    );
    let (first, second) = (body(&rig, 0), body(&rig, 1));
    let history = first.strip_suffix("]}").expect("the messages end the body");
    let kept = format!(
        r#"{history},{{"role":"assistant","content":"","reasoning_content":"{thought}"}},{{"role":"user","content":"{}"}}"#,
        note_text()
    );
    assert_eq!(second, format!("{kept}]}}"), "the thought, then the note");
    assert_eq!(
        ends(&drain(&mut events)),
        [
            TurnEnd::Empty {
                reask: Reask::Asked,
                kept: true
            },
            TurnEnd::Answered {
                finish: Some("stop".to_owned())
            },
        ],
        "a host is told the answer was empty and asked again, as for any empty answer"
    );
    session.prompt(typed("Go on."), go()).await.unwrap();
    assert!(
        body(&rig, 2).starts_with(&kept),
        "later requests extend the same prefix"
    );
}

#[tokio::test]
async fn thoughts_cut_in_a_row_are_each_kept_and_asked_again_until_the_bound_ends_the_run() {
    let thought = long_thought();
    let rig = rig().build((0..4).map(|_| cut_thought(thought)).collect());
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 3),
        "two re-asks, then the run ends"
    );
    let entries = rig.entries(session.id()).await;
    let kinds = kinds(&entries);
    assert_eq!(kinds.iter().filter(|kind| **kind == "assistant").count(), 2);
    let EntryBody::Empty(empty) = &end.last.body else {
        panic!("the run ends on an empty entry");
    };
    assert_eq!(empty.reask, Reask::Twice);
    assert_eq!(body(&rig, 2).matches(thought).count(), 2, "both are kept");
}

#[tokio::test]
async fn a_second_cut_thought_goes_on_and_a_short_empty_answer_after_it_ends_the_run() {
    let thought = long_thought();
    let rig = rig().build(vec![
        cut_thought(thought),
        cut_thought(thought),
        silent(),
        Step::reply(&["never"]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 3));
    assert_eq!(rig.engine.left(), 1);
}

#[tokio::test]
async fn a_long_thought_with_no_turn_left_ends_the_run_off_the_path() {
    let one = Limits {
        turns: 1,
        ..Limits::default()
    };
    let rig = rig()
        .limits(one)
        .build(vec![cut_thought(long_thought()), Step::reply(&["never"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "empty"]
    );
}

#[tokio::test]
async fn a_session_that_sends_no_reasoning_back_asks_again_without_the_thought() {
    let thought = long_thought();
    let rig = rig().build(vec![cut_thought(thought), cut_thought(thought)]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().wire(WireProfile {
            reasoning: ReasoningRule::Drop,
            ..WireProfile::default()
        }))
        .await
        .unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "empty", "note", "empty"]
    );
    assert!(!body(&rig, 1).contains(r#""role":"assistant""#));
}

#[tokio::test]
async fn a_resumed_run_sends_the_re_ask_with_the_kept_thought_as_the_stopped_one_did() {
    let rig = rig().build(vec![
        cut_thought(long_thought()),
        Step::hang(&[]),
        Step::reply(&["Fine."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let cancel = CancellationToken::new();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move { session.prompt(typed("Go."), cancel).await }
    });
    within(async {
        while rig.engine.seen().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    cancel.cancel();
    assert_eq!(run.await.unwrap().unwrap().stop, Stop::Cancelled);
    let id = session.id();
    drop(session);
    let session = rig.harness.open_session(&id).await.unwrap();
    let end = session.resume_run(go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert!(body(&rig, 1).contains(long_thought()));
    assert_eq!(body(&rig, 2), body(&rig, 1));
}

const OFF_THE_PATH: [&str; 5] = ["header", "user", "empty", "note", "assistant"];
const KEPT: [&str; 5] = ["header", "user", "assistant", "note", "assistant"];

#[tokio::test]
async fn a_known_window_bounds_the_kept_thought_with_no_compaction_line() {
    for (window, want) in [
        (Some(40_000), OFF_THE_PATH),
        (Some(80_000), KEPT),
        (None, KEPT),
    ] {
        let rig = rig().build(vec![
            Step::reply(&[])
                .reasoning(&[long_thought()])
                .usage(20_000, 0)
                .completion(35_000),
            Step::reply(&["Fine."]),
        ]);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        session.set_window(window.map(Tokens::new)).unwrap();
        session.prompt(typed("Go."), go()).await.unwrap();
        assert_eq!(
            kinds(&rig.entries(session.id()).await),
            want,
            "window {window:?}"
        );
    }
}

#[tokio::test]
async fn a_thought_the_server_did_not_count_is_measured_by_its_bytes_against_the_window() {
    for (window, want) in [(16_000, OFF_THE_PATH), (40_000, KEPT)] {
        let rig = rig().build(vec![
            Step::reply(&[]).reasoning(&[long_thought()]),
            Step::reply(&["Fine."]),
        ]);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        session
            .set_upkeep(Upkeep::Armed(Line::new(Tokens::new(window), 80).unwrap()))
            .unwrap();
        session.prompt(typed("Go."), go()).await.unwrap();
        assert_eq!(
            kinds(&rig.entries(session.id()).await),
            want,
            "window {window}"
        );
    }
}
