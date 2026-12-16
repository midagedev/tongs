#![cfg(test)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind of entry or event it looks for"
)]

use std::sync::Arc;

use tongs_core::clock::Clock;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NoteKind};
use tongs_core::events::Event;
use tongs_core::run::{Deadline, Session, SessionSpec, Stop, UserInput};
use tongs_core::tools::AllowAll;
use tongs_core::units::Millis;

use super::support::{Rig, Step, TempDir, drain, kinds, rig, tool_spec};

const START: &str = "Context from tongs, not from the user: this run has 10 minutes, and ends at 05:56:40 UTC (`date -u`, where you can run it, shows the time now). You will be told when half of the time is used and when a quarter is left; until you are told, more than half is left. Have a usable result in place before the end.";

const HALF: &str = "Context from tongs, not from the user: half of this run's time is used: 4 minutes left of its 10 minutes.";

const HALF_LEAD: &str = "Context from tongs, not from the user: half of this run's time is used";

const SHORT: &str = "Context from tongs, not from the user: a quarter of this run's time is left: 2 minutes of its 10 minutes. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not.";

const SHORT_LEAD: &str =
    "Context from tongs, not from the user: a quarter of this run's time is left";

fn ten_minutes(rig: &Rig) -> Deadline {
    Deadline::counted_from(rig.clock.now(), Millis::new(600_000))
}

fn reading_for(id: &'static str, ms: u64) -> Step {
    Step::reply(&[]).calls(&[(id, "read")]).paced(0, 0, ms)
}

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
        "the start and the short note: the first reading after the start was already short, so no half note"
    );
    let seen = rig.engine.seen();
    assert!(
        seen[0].last.contains(START) && !seen[0].last.contains(SHORT_LEAD),
        "the first request has the start only: {}",
        seen[0].last
    );
    assert!(
        seen[1].last.contains(SHORT) && !seen[1].last.contains(HALF_LEAD),
        "the second request ends with the short note, and no half note came before it: {}",
        seen[1].last
    );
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
async fn it_is_told_when_half_is_used_then_when_a_quarter_is_left_one_note_a_boundary() {
    let dir = TempDir::new("deadline-half");
    for name in ["r1.txt", "r2.txt", "r3.txt", "r4.txt"] {
        dir.file(name, "hello\n");
    }
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        reading_for("r1", 100_000),
        reading_for("r2", 210_000),
        reading_for("r3", 20_000),
        reading_for("r4", 130_000),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Read them."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 5));
    assert_eq!(
        notes(&rig, &session).await,
        [NoteKind::Deadline, NoteKind::Deadline, NoteKind::Deadline],
        "the start, the half and the short note"
    );
    let counts: Vec<(usize, usize, usize)> = (0..5)
        .map(|n| {
            (
                times_in(&rig, n, "this run has 10 minutes"),
                times_in(&rig, n, HALF_LEAD),
                times_in(&rig, n, SHORT_LEAD),
            )
        })
        .collect();
    assert_eq!(
        counts,
        [(1, 0, 0), (1, 0, 0), (1, 1, 0), (1, 1, 0), (1, 1, 1)],
        "nothing at 100 s, the half note at 310 s, nothing at 330 s, the short note at 460 s"
    );
    let seen = rig.engine.seen();
    assert!(
        seen[2].last.contains(HALF),
        "the third request ends with the half note and the time left then: {}",
        seen[2].last
    );
    assert!(
        seen[4].last.contains(SHORT),
        "the fifth request ends with the short note: {}",
        seen[4].last
    );
    for pair in seen.windows(2) {
        let (first, second) = (&pair[0].body, &pair[1].body);
        assert_eq!(
            second.get(..first.len() - 2),
            Some(&first[..first.len() - 2]),
            "an earlier message is never edited: the prompt cache is a prefix"
        );
    }
}

#[tokio::test]
async fn it_is_never_told_again_after_the_short_note_nor_the_short_note_twice() {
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
            times_in(&rig, 2, HALF_LEAD),
            times_in(&rig, 2, SHORT_LEAD)
        ),
        (1, 0, 1),
        "the third request holds the start and the short note once each, as the second did, and no half note"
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
async fn a_later_run_on_the_same_handle_is_told_the_half_and_the_short_note_when_their_time_comes()
{
    let rig = rig().build(vec![
        Step::reply(&["One."]),
        Step::reply(&["Two."]),
        Step::reply(&["Three."]),
        Step::reply(&["Four."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let mut told = Vec::new();
    for (prompt, wait) in [
        ("one", 310_000),
        ("two", 200_000),
        ("three", 10_000),
        ("four", 0),
    ] {
        session
            .prompt(UserInput::typed(prompt), CancellationToken::new())
            .await
            .unwrap();
        told.push(notes(&rig, &session).await.len());
        rig.clock.advance(Millis::new(wait));
    }
    assert_eq!(
        told,
        [1, 2, 3, 3],
        "the limit is one clock for the handle: the start, the half at 310 s, the short at 510 s, then nothing"
    );
    let seen = rig.engine.seen();
    assert!(
        seen[1].last.contains(
            "Context from tongs, not from the user: half of this run's time is used: 4 minutes left of its 10 minutes.\\n\\ntwo"
        ),
        "the second run's request carries the half note before its prompt: {}",
        seen[1].last
    );
    assert!(
        seen[2].last.contains(
            "Context from tongs, not from the user: a quarter of this run's time is left: 90 seconds of its 10 minutes."
        ) && seen[2].last.ends_with("\\n\\nthree\"}"),
        "the third run's request carries the short note before its prompt: {}",
        seen[2].last
    );
    assert_eq!(
        (
            times_in(&rig, 3, "this run has 10 minutes"),
            times_in(&rig, 3, HALF_LEAD),
            times_in(&rig, 3, SHORT_LEAD)
        ),
        (1, 1, 1),
        "each note once on the path"
    );
}

async fn first_request_after(used_ms: u64) -> (usize, String) {
    let rig = rig().build(vec![Step::reply(&["Done."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    rig.clock.advance(Millis::new(used_ms));
    session
        .prompt(UserInput::typed("Do it."), CancellationToken::new())
        .await
        .unwrap();
    let count = notes(&rig, &session).await.len();
    (count, rig.engine.seen()[0].last.clone())
}

#[tokio::test]
async fn a_first_request_carries_one_deadline_note_that_is_true_for_where_the_run_stands() {
    let (count, ample) = first_request_after(100_000).await;
    assert_eq!(count, 1);
    assert!(
        ample.contains(START) && !ample.contains(HALF_LEAD) && !ample.contains(SHORT_LEAD),
        "more than half left: the start as it always is: {ample}"
    );

    let (count, past_half) = first_request_after(350_000).await;
    assert_eq!(count, 1, "one note, not the start and the half");
    assert!(
        past_half.contains(
            "Context from tongs, not from the user: this run has 4 minutes left of its 10 minutes, and ends at 05:56:40 UTC (`date -u`, where you can run it, shows the time now). You will be told when a quarter of the time is left; until you are told, more than a quarter is left. Have a usable result in place before the end.\\n\\nDo it."
        ) && !past_half.contains("more than half is left")
            && !past_half.contains(HALF_LEAD),
        "half used: what is left, and only the note still to come: {past_half}"
    );

    let (count, short) = first_request_after(500_000).await;
    assert_eq!(count, 1, "one note, not the start and the short");
    assert!(
        short.contains(
            "Context from tongs, not from the user: this run has 100 seconds left of its 10 minutes, and ends at 05:56:40 UTC (`date -u`, where you can run it, shows the time now). That is a quarter of its time or less, and you will not be told again. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not.\\n\\nDo it."
        ) && !short.contains("You will be told")
            && !short.contains(SHORT_LEAD),
        "a quarter or less: what is left and the rule, and no note promised: {short}"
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
            "Context from tongs, not from the user: this run has 5 minutes, and ends at 06:51:40 UTC (`date -u`, where you can run it, shows the time now). You will be told when half of the time is used and when a quarter is left; until you are told, more than half is left. Have a usable result in place before the end.\\n\\ntwo"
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
