#![cfg(test)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind of entry or event it looks for"
)]
//! A run's time limit (design §6.2, §7.6): the model is told the limit in the run's first note and, once, when a quarter of
//! the time is left, by `deadline` notes appended to the path; never more, and nothing without a limit. Every test runs
//! on the rig's fixed clock, which a paced step moves, so no test waits a length of time.

use std::sync::Arc;

use tongs_core::clock::Clock;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NoteKind};
use tongs_core::events::Event;
use tongs_core::run::{Deadline, Session, SessionSpec, Stop, UserInput};
use tongs_core::tools::AllowAll;
use tongs_core::units::Millis;

use super::support::{Rig, Step, TempDir, drain, kinds, rig, tool_spec};

/// The start note of a limit of ten minutes, as the model reads it.
const START: &str = "Context from tongs, not from the user: this run has 10 minutes. When time is short you will be told once; have a usable result in place before then.";

/// The short note of a run with 2 minutes left of its 10.
const SHORT: &str = "Context from tongs, not from the user: the time of this run is short, with 2 minutes left of its 10 minutes. Finish with what works now: make sure what is in place is usable, then say what is done and what is not.";

/// The words that open every short note, whatever the time left says.
const SHORT_LEAD: &str = "Context from tongs, not from the user: the time of this run is short";

/// A limit of ten minutes counted from the rig's clock now.
fn ten_minutes(rig: &Rig) -> Deadline {
    Deadline::counted_from(rig.clock.now(), Millis::new(600_000))
}

/// A step that calls `read` on `id`.txt and takes `ms` of the rig's clock to stream.
fn reading_for(id: &'static str, ms: u64) -> Step {
    Step::reply(&[]).calls(&[(id, "read")]).paced(0, 0, ms)
}

/// The kinds of the `note` entries of the session's journal, in order.
async fn notes(rig: &Rig, session: &Session) -> Vec<NoteKind> {
    rig.entries(session.id())
        .await
        .iter()
        .filter_map(|entry| match &entry.body {
            EntryBody::Note(note) => Some(note.note),
            _ => None,
        })
        .collect()
}

/// How often `needle` is in the body of request `n` the engine saw.
fn times_in(rig: &Rig, n: usize, needle: &str) -> usize {
    let seen = rig.engine.seen();
    String::from_utf8_lossy(&seen[n].body)
        .matches(needle)
        .count()
}

#[tokio::test]
async fn a_run_under_a_limit_is_told_the_limit_in_its_first_note_before_the_prompt() {
    let rig = rig().build(vec![Step::reply(&["Done."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Do it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(notes(&rig, &session).await, [NoteKind::Deadline]);
    let entries = rig.entries(session.id()).await;
    let path: Vec<&str> = kinds(&entries)
        .into_iter()
        .filter(|kind| *kind != "policy")
        .collect();
    assert_eq!(
        path,
        ["header", "note", "user", "assistant"],
        "the note comes before the person's words, as a context note does"
    );
    let seen = rig.engine.seen();
    let (limit, prompt) = (seen[0].last.find(START), seen[0].last.find("Do it."));
    assert!(
        limit.is_some() && limit < prompt,
        "the first request's user message holds the limit, then the prompt: {}",
        seen[0].last
    );
    assert!(
        drain(&mut events).iter().any(|event| matches!(
            event,
            Event::Noted {
                note: NoteKind::Deadline,
                text,
                ..
            } if &**text == START
        )),
        "the note is an event with its text, as every note is"
    );
}

#[tokio::test]
async fn it_is_told_once_more_when_a_quarter_of_the_time_is_left_and_the_note_comes_after_the_messages_before_it()
 {
    let dir = TempDir::new("deadline-quarter");
    dir.file("r1.txt", "hello\n");
    // The first answer takes 460 s of the 600: 140 s are left, under the quarter.
    let rig = rig()
        .tools(Arc::new(AllowAll))
        .build(vec![reading_for("r1", 460_000), Step::reply(&["Done."])]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Read it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert_eq!(
        notes(&rig, &session).await,
        [NoteKind::Deadline, NoteKind::Deadline],
        "the start and the short note"
    );
    let seen = rig.engine.seen();
    assert!(
        seen[0].last.contains(START) && !seen[0].last.contains(SHORT_LEAD),
        "the first request has the start only: {}",
        seen[0].last
    );
    assert!(
        seen[1].last.contains(SHORT),
        "the second request ends with the short note: {}",
        seen[1].last
    );
    // After, not inside: everything request 1 sent is the start of request 2, byte for byte, and the note is a message
    // of its own after the tool's result.
    let (first, second) = (&seen[0].body, &seen[1].body);
    assert!(
        first.ends_with(b"]}"),
        "a body ends with its messages' array"
    );
    assert_eq!(
        second.get(..first.len() - 2),
        Some(&first[..first.len() - 2]),
        "an earlier message is never edited: the prompt cache is a prefix"
    );
    let entries = rig.entries(session.id()).await;
    let path: Vec<&str> = kinds(&entries)
        .into_iter()
        .filter(|kind| *kind != "policy")
        .collect();
    assert_eq!(
        path,
        [
            "header",
            "note",
            "user",
            "assistant",
            "tool",
            "note",
            "assistant"
        ],
        "the short note is on the path after the tool's result, before the answer to it"
    );
}

#[tokio::test]
async fn it_is_never_told_a_third_time_nor_the_short_note_twice() {
    let dir = TempDir::new("deadline-twice");
    dir.file("r1.txt", "hello\n");
    dir.file("r2.txt", "hello\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        reading_for("r1", 460_000),
        reading_for("r2", 100_000),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Read both."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 3));
    assert_eq!(
        notes(&rig, &session).await,
        [NoteKind::Deadline, NoteKind::Deadline],
        "the clock is further into the last quarter at the third request, and nothing is said"
    );
    assert_eq!(
        (
            times_in(&rig, 2, "this run has 10 minutes"),
            times_in(&rig, 2, SHORT_LEAD)
        ),
        (1, 1),
        "the third request holds each note once, as the second did"
    );
}

#[tokio::test]
async fn a_run_with_no_limit_is_told_nothing_of_time_however_long_it_takes() {
    let dir = TempDir::new("deadline-none");
    dir.file("r1.txt", "hello\n");
    let rig = rig()
        .tools(Arc::new(AllowAll))
        .build(vec![reading_for("r1", 9_000_000), Step::reply(&["Done."])]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session
        .prompt(UserInput::typed("Read it."), CancellationToken::new())
        .await
        .unwrap();
    assert!(
        notes(&rig, &session).await.is_empty(),
        "a session nobody gave a deadline writes no note"
    );
    let seen = rig.engine.seen();
    assert!(
        seen.iter()
            .all(|request| !String::from_utf8_lossy(&request.body).contains("this run has")),
        "and no request carries the words"
    );
}

#[tokio::test]
async fn a_limit_taken_off_tells_nothing_more() {
    let dir = TempDir::new("deadline-off");
    dir.file("r1.txt", "hello\n");
    let rig = rig()
        .tools(Arc::new(AllowAll))
        .build(vec![reading_for("r1", 460_000), Step::reply(&["Done."])]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    session.set_deadline(None).unwrap();
    session
        .prompt(UserInput::typed("Read it."), CancellationToken::new())
        .await
        .unwrap();
    assert!(notes(&rig, &session).await.is_empty());
}

#[tokio::test]
async fn the_short_note_is_not_written_for_a_request_that_is_not_made() {
    // A run whose one answer ends it: the time is far gone when it ends, and nothing is written for a request that
    // is never sent.
    let rig = rig().build(vec![Step::reply(&["Done."]).paced(0, 0, 500_000)]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Do it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(notes(&rig, &session).await, [NoteKind::Deadline]);
}

#[tokio::test]
async fn the_short_note_is_not_written_between_an_empty_answer_and_its_re_ask() {
    // The first answer holds nothing and takes 460 s: the re-ask is the path as it was with the `empty` note, and no
    // other note comes between.
    let rig = rig().build(vec![
        Step::reply(&[]).paced(0, 0, 460_000),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Do it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert_eq!(
        notes(&rig, &session).await,
        [NoteKind::Deadline, NoteKind::Empty],
        "the re-ask is not a boundary of the run"
    );
    assert_eq!(times_in(&rig, 1, SHORT_LEAD), 0);
}

#[tokio::test]
async fn a_run_cancelled_before_its_first_request_has_told_the_start_and_its_resume_does_not_tell_it_again()
 {
    let rig = rig().build(vec![Step::reply(&["Hi."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let end = session
        .prompt(UserInput::typed("Hello."), cancel)
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 0));
    assert!(rig.engine.seen().is_empty(), "nothing was sent");
    assert_eq!(notes(&rig, &session).await, [NoteKind::Deadline]);

    let end = session.resume_run(CancellationToken::new()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(
        notes(&rig, &session).await,
        [NoteKind::Deadline],
        "the start was told when the input was written, and the resume tells nothing more"
    );
    let seen = rig.engine.seen();
    assert_eq!(times_in(&rig, 0, "this run has 10 minutes"), 1);
    assert!(seen[0].last.contains(START), "{}", seen[0].last);
}

#[tokio::test]
async fn a_resume_with_no_input_is_told_the_limit_at_its_first_boundary() {
    let rig = rig().build(vec![Step::reply(&["Hi."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    session
        .prompt(UserInput::typed("Hello."), cancel)
        .await
        .unwrap();
    assert!(notes(&rig, &session).await.is_empty(), "no limit yet");

    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let end = session.resume_run(CancellationToken::new()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(notes(&rig, &session).await, [NoteKind::Deadline]);
    let entries = rig.entries(session.id()).await;
    let path: Vec<&str> = kinds(&entries)
        .into_iter()
        .filter(|kind| *kind != "policy")
        .collect();
    assert_eq!(
        path,
        ["header", "user", "note", "assistant"],
        "the start is written where the resumed run's first request is built, after what was already there"
    );
    assert!(rig.engine.seen()[0].last.contains(START));
}

#[tokio::test]
async fn a_second_run_on_the_same_handle_is_not_told_again_and_a_limit_set_again_is() {
    let rig = rig().build(vec![
        Step::reply(&["One."]),
        Step::reply(&["Two."]),
        Step::reply(&["Three."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    for prompt in ["one", "two"] {
        session
            .prompt(UserInput::typed(prompt), CancellationToken::new())
            .await
            .unwrap();
    }
    assert_eq!(
        notes(&rig, &session).await,
        [NoteKind::Deadline],
        "the second run on a handle under the same limit says nothing of it"
    );
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    session
        .prompt(UserInput::typed("three"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        notes(&rig, &session).await,
        [NoteKind::Deadline, NoteKind::Deadline],
        "a limit set again is a new limit and is told"
    );
}

#[tokio::test]
async fn a_session_opened_again_is_told_by_its_new_limit_and_the_earlier_note_stays_as_written() {
    let rig = rig().build(vec![Step::reply(&["One."]), Step::reply(&["Two."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let id = session.id();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    session
        .prompt(UserInput::typed("one"), CancellationToken::new())
        .await
        .unwrap();
    drop(session);
    let first_bytes = rig.engine.seen()[0].body.clone();

    // Another process opens the journal: what was told is the handle's, not the journal's, so the new run's own limit,
    // counted from its own start, is told as the run begins.
    let reopened = rig.harness.open_session(&id).await.unwrap();
    rig.clock.advance(Millis::new(3_600_000));
    reopened
        .set_deadline(Some(Deadline::counted_from(
            rig.clock.now(),
            Millis::new(300_000),
        )))
        .unwrap();
    reopened
        .prompt(UserInput::typed("two"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        notes(&rig, &reopened).await,
        [NoteKind::Deadline, NoteKind::Deadline],
        "the reopened run is told its own limit: the earlier run's note spoke of another clock"
    );
    let seen = rig.engine.seen();
    assert!(
        seen[1].last.contains(
            "Context from tongs, not from the user: this run has 5 minutes. When time is short you will be told once; have a usable result in place before then.\\n\\ntwo"
        ),
        "the second run's request carries its own start note before its prompt: {}",
        seen[1].last
    );
    assert_eq!(
        seen[1].body.get(..first_bytes.len() - 2),
        Some(&first_bytes[..first_bytes.len() - 2]),
        "and the first run's note is where it was, byte for byte"
    );
}
