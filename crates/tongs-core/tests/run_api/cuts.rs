#![cfg(test)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind of entry or event it looks for"
)]
//! An answer cut at the server's length limit (design §6.3): the run asks the model to go on from where it stopped,
//! after a `length` note, up to `Limits::cuts` times in a row; a cut answer's calls never run, whole as they may read.

use std::sync::Arc;

use serde_json::json;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NoteKind, ToolResult};
use tongs_core::events::Event;
use tongs_core::run::{Limits, SessionSpec, Stop, UserInput};
use tongs_core::tools::AllowAll;

use super::support::{Rig, Step, TempDir, drain, kinds, result_of, rig, tool_spec};

/// The note's text, as the model reads it.
const NOTE: &str = "Context from tongs, not from the user: your answer was cut at the server's length limit; continue \
                    from where it stopped, and prefer smaller steps.";

/// An answer of `text`, cut at the length limit.
fn cut(text: &'static str) -> Step {
    Step::reply(&[text]).finish("length")
}

/// The kinds of the `note` entries of the session's journal, in order.
async fn notes(rig: &Rig, session: &tongs_core::run::Session) -> Vec<NoteKind> {
    rig.entries(session.id())
        .await
        .iter()
        .filter_map(|entry| match &entry.body {
            EntryBody::Note(note) => Some(note.note),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_cut_answer_is_asked_to_go_on_after_a_length_note() {
    let rig = rig().build(vec![cut("Once upon a"), Step::reply(&[" time."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = session
        .prompt(UserInput::typed("Tell a story."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "the go-on is a request and a turn, and its answer ends the run"
    );
    assert_eq!(notes(&rig, &session).await, [NoteKind::Length]);
    let entries = rig.entries(session.id()).await;
    let path: Vec<&str> = kinds(&entries)
        .into_iter()
        .filter(|kind| *kind != "policy")
        .collect();
    assert_eq!(
        path,
        ["header", "user", "assistant", "note", "assistant"],
        "the cut answer stays on the path, so the model reads where it stopped"
    );
    let seen = rig.engine.seen();
    assert!(
        seen[1].last.contains(NOTE),
        "the go-on request ends with the note: {}",
        seen[1].last
    );
    assert!(
        drain(&mut events).iter().any(|event| matches!(
            event,
            Event::Noted {
                note: NoteKind::Length,
                ..
            }
        )),
        "the note is an event, as every note is"
    );
}

#[tokio::test]
async fn cut_answers_in_a_row_end_the_run_length_after_two_go_ons() {
    let rig = rig().build(vec![cut("A"), cut("B"), cut("C")]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session
        .prompt(UserInput::typed("Tell a story."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Length, 3));
    assert_eq!(
        notes(&rig, &session).await,
        [NoteKind::Length, NoteKind::Length],
        "two go-ons, and the third cut ends the run"
    );
    assert_eq!(rig.engine.left(), 0);
}

#[tokio::test]
async fn an_answer_that_was_not_cut_starts_the_count_again() {
    let dir = TempDir::new("cuts-again");
    dir.file("r1.txt", "hello\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        cut("A"),
        Step::reply(&[]).calls(&[("r1", "read")]),
        cut("B"),
        cut("C"),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("<task>"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "the round between the cuts set the count back to none"
    );
    assert_eq!(notes(&rig, &session).await.len(), 3);
}

#[tokio::test]
async fn no_go_on_is_granted_where_the_limit_is_none() {
    let limits = Limits {
        cuts: 0,
        ..Limits::default()
    };
    let rig = rig().limits(limits).build(vec![cut("It was a")]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session
        .prompt(UserInput::typed("Tell a story."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Length, 1));
    assert!(notes(&rig, &session).await.is_empty());
}

#[tokio::test]
async fn a_cut_answers_calls_are_not_run_though_their_arguments_read_as_whole() {
    let dir = TempDir::new("cuts-calls");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[])
            .call("w1", "write", &json!({"path": "w.txt", "content": "half"}))
            .finish("length"),
        Step::reply(&["Stopped."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("<task>"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    assert!(
        !dir.join("w.txt").exists(),
        "a call of a cut answer never runs"
    );
    let entries = rig.entries(session.id()).await;
    let ToolResult::Error { name, .. } = result_of(&entries, "w1") else {
        panic!("a named refusal");
    };
    assert_eq!(name.as_str(), "cut_call");
    let path: Vec<&str> = kinds(&entries)
        .into_iter()
        .filter(|kind| *kind != "policy")
        .collect();
    assert_eq!(
        path,
        ["header", "user", "assistant", "tool", "note", "assistant"],
        "the call is answered, then the note asks to go on"
    );
}

#[tokio::test]
async fn a_call_the_cut_reached_mid_arguments_is_not_run_and_the_run_goes_on() {
    let dir = TempDir::new("cuts-half");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[])
            .call_raw("w1", "write", r#"{"path": "w.txt", "content": "ha"#)
            .finish("length"),
        Step::reply(&["Stopped."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("<task>"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    assert!(!dir.join("w.txt").exists(), "half a call never runs");
    let entries = rig.entries(session.id()).await;
    let ToolResult::Error { name, .. } = result_of(&entries, "w1") else {
        panic!("a named refusal");
    };
    assert_eq!(
        name.as_str(),
        "cut_call",
        "the cut is named, not the arguments' slip"
    );
}
