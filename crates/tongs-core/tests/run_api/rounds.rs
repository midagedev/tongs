#![cfg(test)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind of entry or event it looks for"
)]
//! A run that compacts its own tool loop (design §8, "Inside a run"): between two rounds, once the last request's
//! prompt reached the line, the rounds between the turn's opening and its open round go into a summary; the opening and
//! the open round are sent as they stand. A summary that fails, or a compaction that leaves the next request at the
//! line, stops the run's compactions and the run goes on. The token and a dropped future at the summary's wait leave
//! nothing written (R17).

use std::sync::Arc;

use serde_json::{Value, json};
use tongs_core::compaction::{INSTRUCTION, Kept, Line, MARK, Upkeep};
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, Why};
use tongs_core::events::{Event, Wait};
use tongs_core::run::{Session, Stop, UserInput};
use tongs_core::tools::AllowAll;
use tongs_core::units::Tokens;

use super::support::{Rig, Step, TempDir, drain, kinds, rig, tool_spec, wait_for, within};

/// The line every test arms: 60 % of a 10 000-token window, 6000 tokens; a summary may take 2670 of it (`Line::limit`).
fn armed() -> Upkeep {
    Upkeep::Armed(Line::new(Tokens::new(10_000), 60).unwrap())
}

/// A round: one `read` of `<id>.txt`, whose request the engine counted as `prompt` tokens.
fn round(id: &'static str, prompt: u64) -> Step {
    Step::reply(&[]).calls(&[(id, "read")]).usage(prompt, 0)
}

/// The summary a compaction request is answered with.
fn summary() -> Step {
    // 2026-12-13: lengthened from "Read r1 and r2; both said hello." (26 characters other than white space) to pass
    // the rule that a summary holds at least 40; the red lines are in `run_api/compaction.rs`'s `SUMMARY`.
    Step::reply(&["Read r1 and r2; both said hello. Nothing else was asked and nothing is open."])
        .usage(6500, 6400)
}

/// A folder with the files the rounds read, and a session in it with the tools, its runs compacting at [`armed`].
async fn session(rig: &Rig, dir: &TempDir) -> Session {
    for id in ["r1", "r2", "r3", "r4"] {
        dir.file(&format!("{id}.txt"), "hello\n");
    }
    let session = rig.harness.new_session(tool_spec(dir)).await.unwrap();
    session.set_upkeep(armed()).unwrap();
    session
}

/// The messages of the request the engine saw `at`.
fn messages(rig: &Rig, at: usize) -> Vec<Value> {
    let seen = rig.engine.seen();
    let body: Value = serde_json::from_slice(&seen[at].body).unwrap();
    body["messages"].as_array().unwrap().clone()
}

/// The messages without the system message, which every request opens with.
fn after_system(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .filter(|message| message["role"] != "system")
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_run_compacts_its_tool_loop_and_sends_the_opening_the_summary_and_the_open_round() {
    let dir = TempDir::new("rounds-compact");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        // At the line already, but nothing stands between the opening and this open round: no compaction.
        round("r1", 7000),
        // At the line, with r1's round before it: the compaction.
        round("r2", 8000),
        summary(),
        Step::reply(&["Both say hello."]).usage(3000, 0),
    ]);
    let session = session(&rig, &dir).await;
    let mut events = session.events();
    let end = session
        .prompt(
            UserInput::typed("<task> read r1, then r2"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 3),
        "the summary request is not a model turn"
    );
    assert_eq!(
        rig.engine.left(),
        0,
        "four requests: three turns and one summary"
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
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "header",
            "assistant"
        ],
        "one compaction header after the open round's result, and the run went on"
    );
    let header = entries
        .iter()
        .rev()
        .find_map(|entry| match &entry.body {
            EntryBody::Header(header) => match &header.why {
                Why::Compaction(compaction) => Some(compaction.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("a compaction header");
    let second = entries
        .iter()
        .filter(|entry| matches!(entry.body, EntryBody::Assistant(_)))
        .nth(1)
        .unwrap();
    assert_eq!(
        header.tail_start, second.id,
        "the kept tail starts at the open round's answer"
    );

    // The summary request is the list of the request the open round answered, and the instruction.
    let asked = messages(&rig, 1);
    let summary_request = messages(&rig, 2);
    assert_eq!(
        summary_request[..asked.len()],
        asked[..],
        "the summary request extends the list the engine last read"
    );
    assert_eq!(
        summary_request[asked.len()..],
        [json!({"role": "user", "content": INSTRUCTION})],
        "and adds the instruction alone"
    );

    // The request after it: the opening and the summary as one user message, then the open round as it stood.
    let next = after_system(&messages(&rig, 3));
    assert_eq!(
        next.len(),
        3,
        "the opening with the summary, the open round's answer and its result: {next:?}"
    );
    let opened = next[0]["content"].as_str().unwrap();
    assert!(
        opened.starts_with("<task> read r1, then r2\n\n"),
        "the task is sent as the person wrote it, before the summary: {opened}"
    );
    assert!(opened.contains(MARK), "then the summary: {opened}");
    assert_eq!(
        next[1]["tool_calls"][0]["id"], "r2",
        "the open round's answer is kept whole"
    );
    assert_eq!(next[2]["tool_call_id"], "r2", "with its result");
    assert!(
        !next
            .iter()
            .any(|message| message.to_string().contains("\"r1\"")),
        "the first round is in the summary only"
    );

    let compacted: Vec<Event> = drain(&mut events)
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                Event::Compacted { .. } | Event::CompactionStopped { .. }
            )
        })
        .collect();
    assert!(
        matches!(
            compacted.as_slice(),
            [Event::Compacted {
                kept: Kept::Round,
                summarized: 1,
                ..
            }]
        ),
        "one compaction, of a round, and no stop: {compacted:?}"
    );
}

#[tokio::test]
async fn a_reopened_session_sends_what_the_compacted_run_sent_and_a_later_compaction_summarizes_the_turn()
 {
    let dir = TempDir::new("rounds-reopen");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 8000),
        summary(),
        Step::reply(&["Both say hello."]).usage(3000, 0),
        Step::reply(&["Fine."]).usage(4000, 3000),
        Step::reply(&["The task was done; then the user said thanks. Nothing is open."])
            .usage(5000, 4000),
    ]);
    let session = session(&rig, &dir).await;
    let id = session.id();
    session
        .prompt(
            UserInput::typed("<task> read r1, then r2"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    drop(session);
    let session = rig.harness.open_session(&id).await.unwrap();
    session
        .prompt(UserInput::typed("<q2> thanks"), CancellationToken::new())
        .await
        .unwrap();
    let before = messages(&rig, 3);
    let reopened = messages(&rig, 4);
    assert_eq!(
        reopened[..before.len()],
        before[..],
        "a session read back from its journal sends the bytes the run sent"
    );
    // A compaction between turns now: the turn the run compacted is summarized whole, the new one kept.
    let end = session
        .compact(None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::Compacted,
        "the turn before is there to summarize"
    );
    let asked = messages(&rig, 5);
    assert_eq!(
        asked[..reopened.len() - 1],
        reopened[..reopened.len() - 1],
        "its summary request is the projection before the kept turn: the compacted turn as it was sent"
    );
}

#[tokio::test]
async fn a_summary_that_fails_stops_the_runs_compactions_and_the_run_goes_on() {
    let dir = TempDir::new("rounds-failed");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 8000),
        // The summary is cut, asked once more for a shorter one, and cut again: that ends the run's compactions.
        Step::reply(&["Read r1 and"]).finish("length"),
        Step::reply(&["Read r1 and"]).finish("length"),
        round("r3", 9000),
        Step::reply(&["Done."]).usage(9500, 9000),
    ]);
    let session = session(&rig, &dir).await;
    let mut events = session.events();
    let end = session
        .prompt(
            UserInput::typed("<task> read them"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn, "the run went on to its answer");
    assert_eq!(
        rig.engine.left(),
        0,
        "one summary request and its second ask, and none after r3 although it is over the line"
    );
    let entries = rig.entries(session.id()).await;
    assert!(
        !entries
            .iter()
            .skip(1)
            .any(|entry| matches!(entry.body, EntryBody::Header(_))),
        "a summary cut by its length limit writes nothing"
    );
    let stopped: Vec<String> = drain(&mut events)
        .into_iter()
        .filter_map(|event| match event {
            Event::CompactionStopped { refusal } => Some(refusal.text().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(stopped.len(), 1, "said once: {stopped:?}");
    assert!(stopped[0].starts_with("summary_cut"), "{stopped:?}");
}

#[tokio::test]
async fn a_summary_cut_once_is_asked_again_and_the_run_compacts() {
    let dir = TempDir::new("rounds-cut-once");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 8000),
        Step::reply(&["Read r1 and"]).finish("length"),
        summary(),
        Step::reply(&["Both say hello."]).usage(3000, 0),
    ]);
    let session = session(&rig, &dir).await;
    let mut events = session.events();
    let end = session
        .prompt(
            UserInput::typed("<task> read them"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 3),
        "the two summary requests are not model turns"
    );
    assert_eq!(rig.engine.left(), 0, "two summary requests and three turns");
    let seen: Vec<&'static str> = drain(&mut events)
        .iter()
        .filter_map(|event| match event {
            Event::Compacted { .. } => Some("compacted"),
            Event::CompactionStopped { .. } => Some("stopped"),
            _ => None,
        })
        .collect();
    assert_eq!(seen, ["compacted"], "the second ask gave the summary");
}

#[tokio::test]
async fn a_summary_that_is_a_call_is_asked_again_without_tools_inside_a_run_and_the_run_compacts() {
    let dir = TempDir::new("rounds-call-once");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 8000),
        // The summary request lists the tools, and the model calls one: never run, asked again without them.
        Step::reply(&[]).calls(&[("c9", "read")]).usage(8100, 8000),
        summary(),
        Step::reply(&["Both say hello."]).usage(3000, 0),
    ]);
    let session = session(&rig, &dir).await;
    let mut events = session.events();
    let end = session
        .prompt(
            UserInput::typed("<task> read them"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 3),
        "the two summary requests are not model turns"
    );
    let body =
        |at: usize| -> Value { serde_json::from_slice(&rig.engine.seen()[at].body).unwrap() };
    let (first, second) = (body(2), body(3));
    assert!(
        first.get("tool_choice").is_none() && first.get("tools").is_some(),
        "the first summary request of the run lists the tools and sends no tool_choice"
    );
    assert_eq!(
        second["tool_choice"], "none",
        "the second ask withholds them: the run's own compaction asks as a compaction does"
    );
    let (asked, again) = (
        after_system(&messages(&rig, 2)),
        after_system(&messages(&rig, 3)),
    );
    let (_, before_first) = asked.split_last().unwrap();
    let (_, before_second) = again.split_last().unwrap();
    assert_eq!(
        before_second, before_first,
        "and the messages before the instruction are the first ask's"
    );
    let seen: Vec<&'static str> = drain(&mut events)
        .iter()
        .filter_map(|event| match event {
            Event::SummaryAgain { .. } => Some("again"),
            Event::Compacted { .. } => Some("compacted"),
            Event::CompactionStopped { .. } => Some("stopped"),
            _ => None,
        })
        .collect();
    assert_eq!(
        seen,
        ["again", "compacted"],
        "the second ask gave the summary"
    );
}

#[tokio::test]
async fn a_compaction_that_leaves_the_next_request_at_the_line_is_the_runs_last() {
    let dir = TempDir::new("rounds-short");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 8000),
        summary(),
        // The request after the compaction is still at the line.
        round("r3", 7000),
        round("r4", 9000),
        Step::reply(&["Done."]).usage(9500, 9000),
    ]);
    let session = session(&rig, &dir).await;
    let mut events = session.events();
    let end = session
        .prompt(
            UserInput::typed("<task> read them"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    assert_eq!(rig.engine.left(), 0, "one summary request in the run");
    let seen: Vec<&'static str> = drain(&mut events)
        .iter()
        .filter_map(|event| match event {
            Event::Compacted { .. } => Some("compacted"),
            Event::CompactionStopped { refusal }
                if refusal.text().starts_with("compaction_short") =>
            {
                Some("short")
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        seen,
        ["compacted", "short"],
        "the run says it stops compacting, once"
    );
}

#[tokio::test]
async fn a_run_whose_session_is_not_armed_never_compacts() {
    let dir = TempDir::new("rounds-off");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 9900),
        Step::reply(&["Done."]).usage(9950, 9900),
    ]);
    let session = session(&rig, &dir).await;
    session.set_upkeep(Upkeep::Off).unwrap();
    session
        .prompt(
            UserInput::typed("<task> read them"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(rig.engine.left(), 0, "three turns and no summary request");
}

/// A run held at its summary request's wait: the token fires there, or the future is dropped there.
async fn at_the_summary_wait(dropped: bool) {
    let dir = TempDir::new(if dropped {
        "rounds-drop"
    } else {
        "rounds-cancel"
    });
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 8000),
        Step::hang(&[]),
        Step::reply(&["Both say hello."]).usage(3000, 0),
    ]);
    let session = session(&rig, &dir).await;
    let mut events = session.events();
    let cancel = CancellationToken::new();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move {
            session
                .prompt(UserInput::typed("<task> read them"), cancel)
                .await
        }
    });
    wait_for(&mut events, |event| {
        matches!(
            event,
            Event::Waiting {
                wait: Wait::Summary,
                ..
            }
        )
    })
    .await;
    if dropped {
        run.abort();
        let _aborted = run.await;
    } else {
        cancel.cancel();
        let end = within(run).await.unwrap().unwrap();
        assert_eq!(
            end.stop,
            Stop::Cancelled,
            "the token ends the run at the summary's wait"
        );
    }
    let entries = rig.entries(session.id()).await;
    assert!(
        !entries
            .iter()
            .skip(1)
            .any(|entry| matches!(entry.body, EntryBody::Header(_))),
        "nothing is written for a summary that did not come (dropped: {dropped})"
    );
    // The next call sees the path the open round left and runs on from it.
    let end = within(session.resume_run(CancellationToken::new()))
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "resumed after the open round's result (dropped: {dropped})"
    );
}

#[tokio::test]
async fn the_token_at_the_summary_wait_ends_the_run_and_writes_nothing() {
    at_the_summary_wait(false).await;
}

#[tokio::test]
async fn a_future_dropped_at_the_summary_wait_writes_nothing() {
    at_the_summary_wait(true).await;
}
