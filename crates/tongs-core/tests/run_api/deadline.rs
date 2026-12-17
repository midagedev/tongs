#![cfg(test)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind of entry or event it looks for"
)]

use std::sync::{Arc, Mutex};

use tongs_core::BoxFuture;
use tongs_core::clock::Clock;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NoteKind, ToolResult};
use tongs_core::events::Event;
use tongs_core::hooks::{HookEvent, HookReport, Hooks, PostToolInput, PostToolVerdict};
use tongs_core::run::{Deadline, Session, SessionSpec, Stop, UserInput};
use tongs_core::tools::{AllowAll, Decision, Scripted as Answers};
use tongs_core::units::Millis;

use super::support::{Rig, Step, TempDir, drain, http, kinds, rig, tool_spec};

const START: &str = "Context from tongs, not from the user: this run has 10 minutes, and ends at 05:56:40 UTC. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess. Have a usable result in place before the end.";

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
async fn half_of_the_time_used_is_not_a_note_and_the_short_note_comes_once_in_its_time() {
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
        [NoteKind::Deadline, NoteKind::Deadline],
        "the start and the short note"
    );
    let counts: Vec<(usize, usize)> = (0..5)
        .map(|n| {
            (
                times_in(&rig, n, "this run has 10 minutes"),
                times_in(&rig, n, SHORT_LEAD),
            )
        })
        .collect();
    assert_eq!(
        counts,
        [(1, 0), (1, 0), (1, 0), (1, 0), (1, 1)],
        "nothing at 100 s, at 310 s or at 330 s; the short note at 460 s"
    );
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
async fn a_later_run_on_the_same_handle_is_told_the_short_note_when_its_time_comes() {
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
        [1, 1, 2, 2],
        "the limit is one clock for the handle: the start, nothing at 310 s, the short at 510 s, then nothing"
    );
    let seen = rig.engine.seen();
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
            times_in(&rig, 3, SHORT_LEAD)
        ),
        (1, 1),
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
    for used in [100_000, 350_000] {
        let (count, ample) = first_request_after(used).await;
        assert_eq!(count, 1);
        assert!(
            ample.contains(START) && !ample.contains(SHORT_LEAD),
            "more than a quarter left after {used} ms: the start as it always is: {ample}"
        );
    }

    let (count, short) = first_request_after(500_000).await;
    assert_eq!(count, 1, "one note, not the start and the short");
    assert!(
        short.contains(
            "Context from tongs, not from the user: this run has 100 seconds left of its 10 minutes, and ends at 05:56:40 UTC: a quarter of its time or less. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not.\\n\\nDo it."
        ) && !short.contains(SHORT_LEAD),
        "a quarter or less: what is left and the rule in the one note: {short}"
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
            "Context from tongs, not from the user: this run has 5 minutes, and ends at 06:51:40 UTC. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess. Have a usable result in place before the end.\\n\\ntwo"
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

fn an_hour(rig: &Rig) -> Deadline {
    Deadline::counted_from(rig.clock.now(), Millis::new(3_600_000))
}

async fn results(rig: &Rig, session: &Session) -> Vec<String> {
    rig.entries(session.id())
        .await
        .iter()
        .filter_map(|entry| match &entry.body {
            EntryBody::Tool(tool) => Some(match &tool.result {
                ToolResult::Output { text, .. } => text.clone(),
                ToolResult::Error { name, message } => format!("{name}: {message}"),
                ToolResult::Rejected { why: Some(why) } => format!("rejected: {why}"),
                other => format!("{other:?}"),
            }),
            _ => None,
        })
        .collect()
}

const STAMP_LEAD: &str = "[tongs: ";

#[tokio::test]
async fn the_last_result_of_each_turn_ends_with_the_time_left_as_the_clock_reads_when_it_is_written()
 {
    let dir = TempDir::new("deadline-stamp");
    for name in ["r1.txt", "r2.txt", "r3.txt"] {
        dir.file(name, "hello\n");
    }
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[])
            .calls(&[("r1", "read"), ("r2", "read")])
            .paced(0, 0, 540_000),
        reading_for("r3", 2_970_000),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(an_hour(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Read them."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 3));
    let results = results(&rig, &session).await;
    assert_eq!(results.len(), 3);
    assert!(
        !results[0].contains(STAMP_LEAD),
        "one stamp a turn, not one a call: {}",
        results[0]
    );
    let (body, stamp) = results[1].rsplit_once('\n').unwrap();
    assert_eq!(stamp, "[tongs: 51 minutes left of this run's 60 minutes]");
    assert_eq!(
        (results[0].as_str(), body),
        ("r1.txt (1 lines)\nhello\n", "r2.txt (1 lines)\nhello"),
        "the stamp is one line after the result as the tool gave it"
    );
    assert_eq!(
        results[2].rsplit_once('\n').unwrap().1,
        "[tongs: 90 seconds left of this run's 60 minutes]",
        "the next turn's stamp reads the clock again"
    );
    let seen = rig.engine.seen();
    assert_eq!(
        (times_in(&rig, 1, STAMP_LEAD), times_in(&rig, 2, STAMP_LEAD)),
        (1, 2),
        "a request carries each turn's stamp where it was written"
    );
    assert!(
        seen[1]
            .last
            .contains("[tongs: 51 minutes left of this run's 60 minutes]"),
        "{}",
        seen[1].last
    );
    let (second, third) = (&seen[1].body, &seen[2].body);
    assert_eq!(
        third.get(..second.len() - 2),
        Some(&second[..second.len() - 2]),
        "a stamp written is never rewritten: the prompt cache is a prefix"
    );
}

#[tokio::test]
async fn a_refusal_is_stamped_too_and_a_run_with_no_limit_has_no_stamp() {
    for limited in [true, false] {
        let dir = TempDir::new(if limited {
            "deadline-stamp-refusal"
        } else {
            "deadline-stamp-none"
        });
        dir.file("r1.txt", "hello\n");
        let rig = rig().tools(Arc::new(AllowAll)).build(vec![
            reading_for("missing", 540_000),
            reading_for("r1", 0),
            Step::reply(&["Done."]),
        ]);
        let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
        if limited {
            session.set_deadline(Some(an_hour(&rig))).unwrap();
        }
        session
            .prompt(UserInput::typed("Read it."), CancellationToken::new())
            .await
            .unwrap();
        let results = results(&rig, &session).await;
        assert_eq!(results.len(), 2);
        if limited {
            assert!(
                results[0].starts_with("not_found: ")
                    && results[0].ends_with("\n[tongs: 51 minutes left of this run's 60 minutes]"),
                "the model reads a refusal as it reads a result: {}",
                results[0]
            );
            assert!(results[1].ends_with("\n[tongs: 51 minutes left of this run's 60 minutes]"));
        } else {
            assert!(
                results.iter().all(|text| !text.contains(STAMP_LEAD))
                    && rig.engine.seen().iter().all(
                        |request| !String::from_utf8_lossy(&request.body).contains(STAMP_LEAD)
                    ),
                "no limit, no stamp: {results:?}"
            );
        }
    }
}

#[tokio::test]
async fn the_stamp_comes_after_a_result_the_output_cap_cut_and_is_never_cut_itself() {
    let dir = TempDir::new("deadline-stamp-cap");
    dir.file(
        "r1.txt",
        &"a line of a file that is longer than a result may be\n".repeat(40_000),
    );
    let rig = rig()
        .tools(Arc::new(AllowAll))
        .build(vec![reading_for("r1", 540_000), Step::reply(&["Done."])]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(an_hour(&rig))).unwrap();
    session
        .prompt(UserInput::typed("Read it."), CancellationToken::new())
        .await
        .unwrap();
    let results = results(&rig, &session).await;
    assert!(
        results[0].starts_with("r1.txt (lines 1-566 of 40000)\n"),
        "the tool cut its output: {} bytes",
        results[0].len()
    );
    assert!(
        results[0].ends_with(
            "call read with start_line=567]\n[tongs: 51 minutes left of this run's 60 minutes]"
        ),
        "and the stamp is whole after the tool's own line about the cut: {}",
        &results[0][results[0].len().saturating_sub(300)..]
    );
}

#[derive(Default)]
struct ReadingHooks {
    read: Mutex<Vec<(bool, String, usize)>>,
}

impl Hooks for ReadingHooks {
    fn has_hooks(&self, event: HookEvent) -> bool {
        event == HookEvent::PostTool
    }

    fn post_tool<'a>(
        &'a self,
        input: &'a PostToolInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PostToolVerdict>> {
        self.read.lock().unwrap().push((
            input.is_error,
            input.result_text.clone(),
            input.result_bytes,
        ));
        Box::pin(std::future::ready(HookReport::default()))
    }
}

#[tokio::test]
async fn a_post_tool_hook_reads_an_output_and_a_refusal_without_the_stamp_the_journal_holds() {
    let dir = TempDir::new("deadline-stamp-hooks");
    dir.file("r1.txt", "hello\n");
    let hooks = Arc::new(ReadingHooks::default());
    let rig = rig()
        .tools(Arc::new(AllowAll))
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            reading_for("missing", 540_000),
            reading_for("r1", 0),
            Step::reply(&["Done."]),
        ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(an_hour(&rig))).unwrap();
    session
        .prompt(UserInput::typed("Read it."), CancellationToken::new())
        .await
        .unwrap();
    let results = results(&rig, &session).await;
    assert!(
        results.len() == 2 && results.iter().all(|text| text.contains(STAMP_LEAD)),
        "the journal holds both stamps: {results:?}"
    );
    let read = hooks.read.lock().unwrap().clone();
    assert_eq!(
        read.iter()
            .map(|(is_error, ..)| *is_error)
            .collect::<Vec<_>>(),
        [true, false]
    );
    for (is_error, text, bytes) in &read {
        assert!(
            !text.contains(STAMP_LEAD) && *bytes == text.len(),
            "a hook reads what the tool said, a refusal ({is_error}) as an output: {text}"
        );
    }
    assert_eq!(
        results[0],
        format!(
            "not_found: {}\n[tongs: 51 minutes left of this run's 60 minutes]",
            read[0].1
        )
    );
}

fn writing(id: &'static str) -> (&'static str, serde_json::Value) {
    (id, serde_json::json!({"path": "w.txt", "content": "x"}))
}

fn not_today() -> Decision {
    Decision::RejectOnce {
        why: "not today".to_owned(),
    }
}

const REJECTED_STAMPED: &str =
    "rejected: not today\n[tongs: 51 minutes left of this run's 60 minutes]";

#[tokio::test]
async fn a_turn_a_rejection_stopped_has_the_time_left_on_the_rejection_and_the_next_request_reads_it()
 {
    let dir = TempDir::new("deadline-stamp-rejected");
    dir.file("r1.txt", "hello\n");
    let answers = Arc::new(Answers::new(vec![Ok(not_today())]));
    let (id, arguments) = writing("w1");
    let rig = rig().tools(Arc::clone(&answers) as _).build(vec![
        Step::reply(&[])
            .call("r1", "read", &serde_json::json!({"path": "r1.txt"}))
            .call(id, "write", &arguments)
            .call("r2", "read", &serde_json::json!({"path": "r1.txt"}))
            .paced(0, 0, 540_000),
        Step::reply(&["Understood."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(an_hour(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Write."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2), "the run goes on");
    assert_eq!(
        results(&rig, &session).await,
        ["r1.txt (1 lines)\nhello\n", REJECTED_STAMPED, "NotRun"],
        "the rejection is the turn's last result that has text"
    );
    assert_eq!(
        times_in(&rig, 1, STAMP_LEAD),
        1,
        "the request after the turn holds its time left, once"
    );
}

#[tokio::test]
async fn a_turn_whose_every_call_is_rejected_has_the_time_left_once() {
    let dir = TempDir::new("deadline-stamp-all-rejected");
    let answers = Arc::new(Answers::new(vec![Ok(not_today()), Ok(not_today())]));
    let ((first, first_arguments), (second, second_arguments)) = (writing("w1"), writing("w2"));
    let rig = rig().tools(Arc::clone(&answers) as _).build(vec![
        Step::reply(&[])
            .call(first, "write", &first_arguments)
            .paced(0, 0, 540_000),
        Step::reply(&[])
            .call(first, "write", &first_arguments)
            .call(second, "write", &second_arguments),
        Step::reply(&["Understood."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(an_hour(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Write."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 3));
    assert_eq!(
        results(&rig, &session).await,
        [REJECTED_STAMPED, REJECTED_STAMPED, "NotRun"],
        "one call and it is rejected; two, and the first one's rejection ends the turn"
    );
    assert_eq!(
        (times_in(&rig, 1, STAMP_LEAD), times_in(&rig, 2, STAMP_LEAD)),
        (1, 2)
    );
}

#[tokio::test]
async fn time_lost_to_a_rate_limit_is_on_the_next_result_and_in_the_short_note() {
    let dir = TempDir::new("deadline-rate");
    dir.file("r1.txt", "hello\n");
    dir.file("r2.txt", "hello\n");
    let mut steps = vec![reading_for("r1", 1_000)];
    steps.extend((0..19).map(|_| Step::refuse(http(429, "rate_limit_error", None))));
    steps.extend([reading_for("r2", 1_000), Step::reply(&["Done."])]);
    let rig = rig().tools(Arc::new(AllowAll)).build(steps);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.set_deadline(Some(ten_minutes(&rig))).unwrap();
    let end = session
        .prompt(UserInput::typed("Read them."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 3));
    let results = results(&rig, &session).await;
    assert!(
        results[0].ends_with("[tongs: 9 minutes left of this run's 10 minutes]"),
        "{}",
        results[0]
    );
    assert!(
        results[1].ends_with("[tongs: 2 minutes left of this run's 10 minutes]"),
        "the first result after 451 s of waits has the time as it is: {}",
        results[1]
    );
    let seen = rig.engine.seen();
    assert!(
        seen[1..=20].iter().all(|sent| sent.body == seen[1].body),
        "a request sent again is the same bytes, so its last line is the time before the waits"
    );
    assert!(seen[21].last.contains(SHORT_LEAD), "{}", seen[21].last);
}
