#![cfg(test)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind of entry or event it looks for"
)]

use std::sync::Arc;

use serde_json::{Value, json};
use tongs_core::compaction::{INSTRUCTION, Kept, Line, MARK, Relief, Upkeep};
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, Why};
use tongs_core::events::{Event, Wait};
use tongs_core::run::{RunError, Session, Stop, UserInput};
use tongs_core::tools::AllowAll;
use tongs_core::units::Tokens;

use super::empty::long_thought;
use super::support::{Rig, Step, TempDir, drain, http, kinds, rig, tool_spec, wait_for, within};

fn armed() -> Upkeep {
    Upkeep::Armed(Line::new(Tokens::new(10_000), 60).unwrap())
}

fn round(id: &'static str, prompt: u64) -> Step {
    Step::reply(&[]).calls(&[(id, "read")]).usage(prompt, 0)
}

fn summary() -> Step {
    Step::reply(&["Read r1 and r2; both said hello. Nothing else was asked and nothing is open."])
        .usage(6500, 6400)
}

async fn session(rig: &Rig, dir: &TempDir) -> Session {
    for id in ["r1", "r2", "r3", "r4"] {
        dir.file(&format!("{id}.txt"), "hello\n");
    }
    let session = rig.harness.new_session(tool_spec(dir)).await.unwrap();
    session.set_upkeep(armed()).unwrap();
    session
}

fn messages(rig: &Rig, at: usize) -> Vec<Value> {
    let seen = rig.engine.seen();
    let body: Value = serde_json::from_slice(&seen[at].body).unwrap();
    body["messages"].as_array().unwrap().clone()
}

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
        round("r1", 7000),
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
async fn a_kept_thought_over_the_line_is_summarized_after_the_round_the_re_ask_began() {
    let thought = long_thought();
    let dir = TempDir::new("rounds-thought");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 3_000),
        Step::reply(&[])
            .reasoning(&[thought])
            .usage(20_000, 0)
            .completion(5_000),
        round("r2", 26_000),
        summary(),
        Step::reply(&["Both say hello."]).usage(3_000, 0),
    ]);
    let session = session(&rig, &dir).await;
    session
        .set_upkeep(Upkeep::Armed(Line::new(Tokens::new(40_000), 60).unwrap()))
        .unwrap();
    let end = session
        .prompt(
            UserInput::typed("<task> read r1, then r2"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 4));
    assert_eq!(rig.engine.left(), 0, "four turns and one summary");
    let carries = |at: usize| {
        messages(&rig, at)
            .iter()
            .any(|message| message["reasoning_content"] == thought)
    };
    assert_eq!(
        [1, 2, 3, 4].map(carries),
        [false, true, true, false],
        "the re-ask and the summary request read the thought, and the summary stands for it after"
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
async fn a_summary_that_fails_is_asked_for_again_once_the_context_has_grown() {
    let dir = TempDir::new("rounds-failed-again");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 7000),
        Step::reply(&[]).calls(&[("c8", "read")]).usage(7100, 7000),
        Step::reply(&[]).calls(&[("c9", "read")]).usage(7100, 7000),
        round("r3", 7500),
        round("r4", 8500),
        summary(),
        Step::reply(&["Done."]).usage(3000, 0),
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
    assert_eq!(
        rig.engine.left(),
        0,
        "7,500 is the first size known after the failure, and 1,000 more is a quarter of the way from the line to the window"
    );
    let seen: Vec<&'static str> = drain(&mut events)
        .iter()
        .filter_map(|event| match event {
            Event::Compacted { .. } => Some("compacted"),
            Event::CompactionStopped { .. } => Some("stopped"),
            _ => None,
        })
        .collect();
    assert_eq!(
        seen,
        ["stopped", "compacted"],
        "one summary that was a call does not leave the run to fill its window"
    );
}

#[tokio::test]
async fn a_summary_that_fails_writes_nothing_and_the_run_goes_on() {
    let dir = TempDir::new("rounds-failed");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 8000),
        Step::reply(&["Read r1 and"]).finish("length"),
        Step::reply(&["Read r1 and"]).finish("length"),
        round("r3", 8900),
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
        "one summary request and its second ask, and none after r3, which is over the line and has grown too little"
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
async fn a_thought_that_does_not_fit_is_not_kept_after_a_compaction_failed_and_stopped() {
    let dir = TempDir::new("rounds-failed-thought");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1_000),
        round("r2", 8_000),
        Step::reply(&["Read r1 and"]).finish("length"),
        Step::reply(&["Read r1 and"]).finish("length"),
        Step::reply(&[])
            .reasoning(&[long_thought()])
            .usage(8_100, 0)
            .completion(5_000),
        Step::reply(&["Both say hello."]),
    ]);
    let session = session(&rig, &dir).await;
    session
        .prompt(
            UserInput::typed("<task> read r1, then r2"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(rig.engine.left(), 0, "the summary failed twice");
    assert_eq!(
        kinds(&rig.entries(session.id()).await)[6..],
        ["tool", "empty", "note", "assistant"],
        "the window is known while the next summary waits for the context to grow"
    );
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

async fn stopped_at_its_summary(rig: &Rig, dir: &TempDir, earlier: bool) -> Session {
    let session = session(rig, dir).await;
    if earlier {
        session
            .prompt(UserInput::typed("<first> hi"), CancellationToken::new())
            .await
            .unwrap();
    }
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
    cancel.cancel();
    assert_eq!(within(run).await.unwrap().unwrap().stop, Stop::Cancelled);
    session
}

fn until_stopped(earlier: bool) -> Vec<Step> {
    let mut steps = vec![round("r1", 1000), round("r2", 8000), Step::hang(&[])];
    if earlier {
        steps.insert(0, Step::reply(&["Hello."]).usage(500, 0));
    }
    steps
}

fn too_long() -> Step {
    Step::refuse(http(400, "exceed_context_size_error", None))
}

fn told(rig: &Rig, at: usize) -> [bool; 6] {
    let body = serde_json::to_string(&after_system(&messages(rig, at))).unwrap();
    [
        "<first>",
        "<task>",
        MARK.trim(),
        "\"r1\"",
        "\"r2\"",
        "<next>",
    ]
    .map(|part| body.contains(part))
}

#[tokio::test]
async fn a_message_after_a_run_stopped_at_its_summary_summarizes_all_but_the_unread_round() {
    for earlier in [false, true] {
        let dir = TempDir::new("rounds-stopped-then-message");
        let mut steps = until_stopped(earlier);
        steps.extend([
            too_long(),
            summary(),
            Step::reply(&["Both say hello."]).usage(3000, 0),
        ]);
        let rig = rig().tools(Arc::new(AllowAll)).build(steps);
        let session = stopped_at_its_summary(&rig, &dir, earlier).await;
        let end =
            within(session.prompt(UserInput::typed("<next> go on"), CancellationToken::new()))
                .await
                .unwrap();
        assert_eq!(end.stop, Stop::EndTurn, "(an earlier turn: {earlier})");
        assert_eq!(rig.engine.left(), 0, "one refusal and one summary");
        assert_eq!(
            told(&rig, 5 + usize::from(earlier)),
            [false, true, true, false, true, true],
            "the opening, the summary, the unread round and the new message (an earlier turn: {earlier})"
        );
    }
}

#[tokio::test]
async fn a_compaction_asked_for_after_such_a_stop_keeps_the_unread_round_and_the_refusal_names_it()
{
    for earlier in [false, true] {
        let dir = TempDir::new("rounds-stopped-then-compact");
        let mut steps = until_stopped(earlier);
        steps.extend([
            too_long(),
            summary(),
            Step::reply(&["Both say hello."]).usage(3000, 0),
        ]);
        let rig = rig().tools(Arc::new(AllowAll)).build(steps);
        let session = stopped_at_its_summary(&rig, &dir, earlier).await;
        session.set_upkeep(Upkeep::Off).unwrap();
        let error = session
            .prompt(UserInput::typed("<next> go on"), CancellationToken::new())
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                RunError::ContextFull {
                    relief: Relief::Compact,
                    ..
                }
            ),
            "{error:?}"
        );
        session
            .compact(None, CancellationToken::new())
            .await
            .unwrap();
        let end = session.resume_run(CancellationToken::new()).await.unwrap();
        assert_eq!(end.stop, Stop::EndTurn, "(an earlier turn: {earlier})");
        assert_eq!(
            told(&rig, 5 + usize::from(earlier)),
            [false, true, true, false, true, true],
            "(an earlier turn: {earlier})"
        );
    }
}

fn summary_asked(rig: &Rig, at: usize) -> (u64, bool, bool) {
    let body: Value = serde_json::from_slice(&rig.engine.seen()[at].body).unwrap();
    let text = body.to_string();
    assert!(
        text.contains(&INSTRUCTION[..40]),
        "request {at} is a summary's"
    );
    (
        body["max_tokens"].as_u64().unwrap(),
        text.contains("\"r1\""),
        text.contains("\"r2\""),
    )
}

#[tokio::test]
async fn a_round_whose_request_leaves_a_summary_no_room_is_kept_and_the_one_before_it_is_summarized()
 {
    for (last, room) in [(9_999, "none"), (9_200, "95 tokens"), (8_500, "795 tokens")] {
        let dir = TempDir::new("rounds-no-room");
        let rig = rig().tools(Arc::new(AllowAll)).build(vec![
            round("r1", 1000),
            round("r2", 5000),
            round("r3", last),
            summary(),
            Step::reply(&["All say hello."]).usage(3000, 0),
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
        assert_eq!((end.stop, rig.engine.left()), (Stop::EndTurn, 0), "{room}");
        assert!(
            !drain(&mut events)
                .iter()
                .any(|event| matches!(event, Event::CompactionStopped { .. })),
            "{room}"
        );
        assert_eq!(
            summary_asked(&rig, 3),
            (2_670, true, false),
            "{room}: the summary is asked before the second round, with its whole limit"
        );
        let sent = serde_json::to_string(&messages(&rig, 4)).unwrap();
        assert!(
            ["<task>", MARK.trim(), "\"r2\"", "\"r3\""]
                .iter()
                .all(|part| sent.contains(part))
                && !sent.contains("\"r1\""),
            "{room}: the opening, the summary and both rounds: {sent}"
        );
    }
}

#[tokio::test]
async fn a_round_whose_request_leaves_a_summary_enough_room_is_still_cut_before() {
    let dir = TempDir::new("rounds-enough-room");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 5000),
        round("r3", 8_250),
        summary(),
        Step::reply(&["All say hello."]).usage(3000, 0),
    ]);
    let session = session(&rig, &dir).await;
    session
        .prompt(
            UserInput::typed("<task> read them"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(summary_asked(&rig, 3), (1_045, true, true));
}

#[tokio::test]
async fn a_loop_with_no_round_that_leaves_room_goes_on_without_a_compaction_as_before() {
    let dir = TempDir::new("rounds-never-room");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 9_900),
        round("r2", 9_950),
        Step::reply(&["Both say hello."]).usage(9_960, 0),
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
    assert_eq!((end.stop, rig.engine.left()), (Stop::EndTurn, 0));
    let stopped: Vec<String> = drain(&mut events)
        .into_iter()
        .filter_map(|event| match event {
            Event::CompactionStopped { refusal } => Some(refusal.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        matches!(stopped.as_slice(), [only] if only.contains("summary_no_room")),
        "{stopped:?}"
    );
}

#[tokio::test]
async fn a_compaction_asked_for_at_a_full_window_is_cut_where_its_summary_has_room() {
    let dir = TempDir::new("rounds-manual-room");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 2000),
        Step::reply(&["Both say hello."]).usage(9_900, 0),
        Step::reply(&["Hello again."]).usage(9_950, 0),
        summary(),
    ]);
    let session = session(&rig, &dir).await;
    session.set_upkeep(Upkeep::Off).unwrap();
    for text in ["<task> read them", "<next> again"] {
        session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await
            .unwrap();
    }
    session.set_upkeep(armed()).unwrap();
    let limit = Some(Tokens::new(1_250));
    session
        .compact(limit, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary_asked(&rig, 4),
        (1_250, true, false),
        "9,950 tokens before the last turn leave no room, 2,000 before the second round do"
    );
}

#[tokio::test]
async fn a_round_an_earlier_summary_kept_is_weighed_by_its_bytes_when_the_last_leaves_no_room() {
    let dir = TempDir::new("rounds-weighed");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 3_000),
        round("r2", 11_000),
        round("r3", 19_000),
        summary(),
        round("r4", 19_500),
        too_long(),
        summary(),
        Step::reply(&["All say hello."]).usage(11_000, 0),
    ]);
    let session = session(&rig, &dir).await;
    let line = Line::new(Tokens::new(20_000), 60).unwrap();
    session.set_upkeep(Upkeep::Armed(line)).unwrap();
    for id in ["r1", "r2", "r3"] {
        let text =
            "a line of a file that is some eighty characters long, as many lines of code are\n";
        dir.file(&format!("{id}.txt"), &text.repeat(340));
    }
    let end = session
        .prompt(
            UserInput::typed("<task> read them"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!((end.stop, rig.engine.left()), (Stop::EndTurn, 0));
    let (limit, _, second) = summary_asked(&rig, 6);
    let asked = serde_json::to_string(&messages(&rig, 6)).unwrap();
    assert_eq!(
        (limit, second, asked.contains("\"r3\"")),
        (4_096, true, false),
        "no count says how long the request before the third round is now; its share of the bytes does"
    );
}

#[tokio::test]
async fn an_earlier_cut_is_taken_only_when_what_it_keeps_still_leaves_the_line() {
    let dir = TempDir::new("rounds-keeps-too-much");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 2000),
        round("r3", 8_600),
        summary(),
        Step::reply(&["All say hello."]).usage(3000, 0),
    ]);
    let session = session(&rig, &dir).await;
    dir.file("r2.txt", &"hello again\n".repeat(2_000));
    session
        .prompt(
            UserInput::typed("<task> read them"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        summary_asked(&rig, 3),
        (695, true, true),
        "the second round is most of the window, so the cut stays after it"
    );
}

#[tokio::test]
async fn a_compaction_asked_for_is_sized_by_what_stands_before_the_kept_turn_and_names_it_answered()
{
    let dir = TempDir::new("rounds-paste");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&["Hello."]).usage(1000, 0),
        Step::reply(&["Read it."]).usage(9_000, 0),
        summary(),
    ]);
    let session = session(&rig, &dir).await;
    for text in ["<task> hi".to_owned(), "<paste> ".repeat(6_000)] {
        session
            .prompt(UserInput::typed(&text), CancellationToken::new())
            .await
            .unwrap();
    }
    session
        .compact(Some(Tokens::new(1_250)), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary_asked(&rig, 2).0, 1_250);
}

#[tokio::test]
async fn a_cut_inside_a_turn_that_has_its_answer_says_answered() {
    let dir = TempDir::new("rounds-answered");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        round("r1", 1000),
        round("r2", 2000),
        Step::reply(&["Both say hello."]).usage(9_900, 0),
        Step::reply(&["Hello again."]).usage(9_950, 0),
        summary(),
    ]);
    let session = session(&rig, &dir).await;
    session.set_upkeep(Upkeep::Off).unwrap();
    for text in ["<task> read them", "<next> again"] {
        session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await
            .unwrap();
    }
    session.set_upkeep(armed()).unwrap();
    let mut events = session.events();
    session
        .compact(Some(Tokens::new(1_250)), CancellationToken::new())
        .await
        .unwrap();
    let kept: Vec<Kept> = drain(&mut events)
        .into_iter()
        .filter_map(|event| match event {
            Event::Compacted { kept, .. } => Some(kept),
            _ => None,
        })
        .collect();
    assert_eq!(kept, [Kept::Answered]);
}
