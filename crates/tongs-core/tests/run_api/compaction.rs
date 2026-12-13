#![cfg(test)]
//! Compaction (design §8) through the run API: one `header` entry with the summary, the request that follows it, a
//! reopened session's request, each way the request can fail (nothing is written, and the next request is the one it
//! would have been), the events of the run, the branches that do not hold the compaction, and the turn the engine
//! refused as too long: a new prompt, or a tool loop, that does not fit is compacted and left unfinished.

use std::sync::Arc;

use serde_json::Value;
use tongs_core::compaction::{END, INSTRUCTION, Kept, MARK, Relief, marked};
use tongs_core::digest::PrefixDigest;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{Entry, EntryBody, HeadName, Kind, Why};
use tongs_core::events::{Event, RunStart, Wait};
use tongs_core::outcome::Reused;
use tongs_core::run::{
    Limits, RunEnd, RunError, Session, SessionSpec, Stop, UnreadableMark, UserInput,
};
use tongs_core::tools::AllowAll;
use tongs_core::units::Tokens;
use tongs_core::wire::{Reasoning, ReasoningBudget};

use super::support::{
    End, Rig, Step, TempDir, connect, drain, http, kinds, rig, server_error, tool_spec, wait_for,
    within,
};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

fn token() -> CancellationToken {
    CancellationToken::new()
}

/// The summary the scripted engine answers a compaction with, in the two pieces the stream delivers it in.
// Re-pinned 2026-12-13 (design §8 "The second ask"): a summary of fewer than 40 characters other than white space
// is no summary, and this one held 36, so it was asked again and its test failed. Red lines with the rule in and the
// fixtures as they were: 34 existing tests, 25 of `run_api` (among them
// `a_compaction_writes_one_header_and_the_next_request_sends_the_summary_and_the_kept_turn`: `called `Result::unwrap()` on
// an `Err` value: SummaryShort { chars: 6 }`, the script's next step being asked after this one), 1 of `vision`, 5 unit
// tests of the CLI and 3 of its integration tests, each on a short summary. The text is longer now; no assertion was
// loosened, each still compares the stored text with this one.
const SUMMARY: &str =
    "The user asked about alpha, beta and gamma. All three were answered and nothing is open.";
/// The summary of the second compaction of a session (the first one's [`SUMMARY`] is in its history), of the same length rule.
const SECOND_SUMMARY: &str =
    "The second summary: the first four questions are answered and nothing is open.";
/// Where [`SUMMARY`] is cut in two chunks: the engine streams it in pieces.
const SUMMARY_SPLIT: usize = 28;

/// The first three turns every test starts from: a prompt each, answered, with counts.
fn three_turns() -> Vec<Step> {
    vec![
        Step::reply(&["<a1> ok"]).usage(20, 0),
        Step::reply(&["<a2> ok"]).usage(40, 20),
        Step::reply(&["<a3> ok"]).usage(60, 40),
    ]
}

/// A session with the three turns run.
async fn after_three_turns(rig: &Rig) -> Session {
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("You are terse."))
        .await
        .unwrap();
    for text in ["<q1> alpha", "<q2> beta", "<q3> gamma"] {
        let end = session.prompt(typed(text), token()).await.unwrap();
        assert_eq!(end.stop, Stop::EndTurn);
    }
    session
}

/// The summary step: the answer a compaction request gets.
fn summary() -> Step {
    let (head, tail) = SUMMARY.split_at(SUMMARY_SPLIT);
    Step::reply(&[head, tail]).usage(900, 800)
}

/// The body of the last request the engine saw, as text.
fn last_body(rig: &Rig) -> String {
    let seen = rig.engine.seen();
    String::from_utf8_lossy(&seen.last().expect("a request was sent").body).into_owned()
}

/// The kinds of the session's entries, as written.
async fn written(rig: &Rig, session: &Session) -> Vec<&'static str> {
    kinds(&rig.entries(session.id()).await)
}

/// The compaction header among `entries`, with the entry's id.
fn header_of(entries: &[Arc<Entry>]) -> Option<&Arc<Entry>> {
    entries.iter().rev().find(|entry| {
        matches!(&entry.body, EntryBody::Header(header) if matches!(header.why, Why::Compaction(_)))
    })
}

/// The events of one run, by short name, the grammar a surface draws a compaction from.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test names the events a compaction's grammar holds and shows the rest by their debug text"
)]
fn shape(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event {
            Event::RunStarted { how, .. } => match how {
                RunStart::Prompt => "run_started prompt".to_owned(),
                RunStart::Resume => "run_started resume".to_owned(),
                RunStart::Compaction => "run_started compaction".to_owned(),
            },
            Event::Waiting { wait, .. } => match wait {
                Wait::Summary => "waiting summary".to_owned(),
                Wait::Retry { .. } => "waiting retry".to_owned(),
                Wait::RequestSent { .. } => "waiting request_sent".to_owned(),
                Wait::Approval { .. } => "waiting approval".to_owned(),
                Wait::Tool { .. } => "waiting tool".to_owned(),
            },
            Event::SummaryAgain { why, .. } => format!("summary_again {}", why.name()),
            Event::Compacted { summarized, .. } => format!("compacted {summarized}"),
            Event::RunEnded { stop, turns } => format!("run_ended {} {turns}", stop.name()),
            Event::RunFailed { refusal } => {
                format!("run_failed {}", refusal.name().unwrap_or("unnamed"))
            }
            Event::TurnStarted { .. } => "turn_started".to_owned(),
            Event::FirstToken { .. } => "first_token".to_owned(),
            Event::TextDelta { .. } => "text_delta".to_owned(),
            Event::ThoughtDelta { .. } => "thought_delta".to_owned(),
            Event::TurnEnded { .. } => "turn_ended".to_owned(),
            other => format!("other {other:?}").chars().take(40).collect(),
        })
        .collect()
}

#[tokio::test]
async fn a_compaction_writes_one_header_and_the_next_request_sends_the_summary_and_the_kept_turn() {
    let mut steps = three_turns();
    steps.push(summary());
    steps.push(Step::reply(&["<a4> ok"]).usage(80, 0));
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    let before = rig.entries(session.id()).await;

    let end = session.compact(None, token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Compacted, 0));
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "user",
            "assistant",
            "user",
            "assistant",
            "user",
            "assistant",
            "header"
        ],
        "one entry is appended, and none before it is touched"
    );
    assert_eq!(&entries[..before.len()], &before[..]);
    assert_eq!(end.last, entries[7]);
    let EntryBody::Header(header) = &entries[7].body else {
        panic!("the compaction is a header entry");
    };
    let Why::Compaction(compaction) = &header.why else {
        panic!("with the compaction why: {:?}", header.why);
    };
    assert_eq!(compaction.summary, marked(SUMMARY));
    assert_eq!(
        compaction.tail_start, entries[5].id,
        "the kept turn is the last one: its user entry is the first kept"
    );
    assert_eq!(compaction.instruction, INSTRUCTION);
    assert_eq!(
        compaction.usage.reused,
        Reused::Reported {
            prompt: Tokens::new(900),
            cached: Tokens::new(800)
        },
        "the header keeps the summary request's own counts"
    );
    assert_eq!(entries[7].parent, Some(entries[6].id));
    rig.path_is_whole(session.id()).await;

    // The summary request: the projection of what comes before the kept turn (system, two turns: 5 messages) and the
    // instruction as one more user message. The kept turn, the third, is not asked about.
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 4);
    assert_eq!(seen[3].messages, 6);
    assert!(
        seen[3].last.contains("Summarize the conversation so far"),
        "the request ends with the fixed instruction: {}",
        seen[3].last
    );
    let asked = String::from_utf8_lossy(&seen[3].body).into_owned();
    for held in ["<q1> alpha", "<a1> ok", "<q2> beta", "<a2> ok"] {
        assert!(
            asked.contains(held),
            "it holds {held:?}, which it asks about: {asked}"
        );
    }
    for kept in ["<q3>", "<a3>"] {
        assert!(
            !asked.contains(kept),
            "and not {kept:?}: the kept turn is not sent to be summarized: {asked}"
        );
    }

    // The next prompt: the system text, the summary merged with the kept turn's first message, the kept answer, and the
    // new message; nothing of the first two turns.
    session.prompt(typed("<q4> delta"), token()).await.unwrap();
    let after = rig.engine.seen();
    assert_eq!(after[4].messages, 4);
    let body = last_body(&rig);
    for kept in [
        MARK.split('.').next().unwrap(),
        SUMMARY,
        "<q3> gamma",
        "<a3> ok",
        "<q4> delta",
    ] {
        assert!(body.contains(kept), "the request holds {kept:?}: {body}");
    }
    for gone in ["<q1>", "<a1>", "<q2>", "<a2>"] {
        assert!(
            !body.contains(gone),
            "the request leaves {gone:?} out: {body}"
        );
    }
    assert_eq!(
        written(&rig, &session).await.len(),
        10,
        "the journal holds the new turn after the compaction, and everything before it"
    );
}

#[tokio::test]
async fn a_reopened_session_sends_the_request_the_live_one_would_send() {
    async fn fourth_request(reopen: bool) -> (Vec<u8>, PrefixDigest) {
        let mut steps = three_turns();
        steps.push(summary());
        steps.push(Step::reply(&["<a4> ok"]).usage(80, 0));
        let rig = rig().build(steps);
        let mut session = after_three_turns(&rig).await;
        session.compact(None, token()).await.unwrap();
        if reopen {
            let id = session.id();
            drop(session);
            session = rig.harness.open_session(&id).await.unwrap();
        }
        session.prompt(typed("<q4> delta"), token()).await.unwrap();
        let seen = rig.engine.seen();
        let last = seen.last().unwrap();
        (last.body.clone(), last.digest)
    }
    let live = fourth_request(false).await;
    let reopened = fourth_request(true).await;
    assert_eq!(
        String::from_utf8_lossy(&live.0),
        String::from_utf8_lossy(&reopened.0),
        "the bytes of the request are the same, live and reopened"
    );
    assert_eq!(live.1, reopened.1, "and so is its prefix digest");
}

/// Three turns, then a compaction attempt answered by `step` under `act`, then the fourth prompt: what the attempt
/// returned, the kinds of the entries after it, and the bytes of the fourth request. With no `step`, the attempt is left
/// out: the control.
async fn attempted(
    step: Option<Step>,
    act: impl AsyncFnOnce(&Session) -> Result<RunEnd, RunError>,
) -> (Option<Result<RunEnd, RunError>>, Vec<&'static str>, String) {
    let (result, after_attempt, body, _) = attempted_steps(step.into_iter().collect(), act).await;
    (result, after_attempt, body)
}

/// [`attempted`] with the attempt answered by `steps` in turn, and how many requests the attempt sent. With no step, the
/// attempt is left out: the control.
async fn attempted_steps(
    steps: Vec<Step>,
    act: impl AsyncFnOnce(&Session) -> Result<RunEnd, RunError>,
) -> (
    Option<Result<RunEnd, RunError>>,
    Vec<&'static str>,
    String,
    usize,
) {
    let mut script = three_turns();
    let tried = !steps.is_empty();
    script.extend(steps);
    script.push(Step::reply(&["<a4> ok"]).usage(80, 0));
    let rig = rig().build(script);
    let session = after_three_turns(&rig).await;
    let sent_before = rig.engine.seen().len();
    let result = if tried {
        Some(act(&session).await)
    } else {
        None
    };
    let sent = rig.engine.seen().len() - sent_before;
    let after_attempt = written(&rig, &session).await;
    session.prompt(typed("<q4> delta"), token()).await.unwrap();
    (result, after_attempt, last_body(&rig), sent)
}

/// A compaction attempt that fails as `step` makes it fail: the error it returns, which names the failure; nothing is
/// written; and the next request is byte for byte the one a session that never attempted one sends.
async fn refused(step: Step) -> RunError {
    refused_steps(vec![step]).await.0
}

/// [`refused`] for an attempt that `steps` answer in turn, with how many requests the attempt sent.
async fn refused_steps(steps: Vec<Step>) -> (RunError, usize) {
    let (_, control_kinds, control_body) =
        attempted(None, async |_| panic!("the control attempts nothing")).await;
    let (result, kinds_after, body, sent) =
        attempted_steps(steps, async |session| session.compact(None, token()).await).await;
    assert_eq!(
        kinds_after, control_kinds,
        "a failed compaction writes no entry, and no partial"
    );
    assert_eq!(
        body, control_body,
        "and the next request is the one the session would have sent"
    );
    let error = result
        .expect("the attempt was made")
        .expect_err("the compaction did not work");
    (error, sent)
}

#[tokio::test]
async fn a_summary_request_the_server_asks_to_wait_too_long_for_is_named_and_changes_nothing() {
    let error = refused(Step::refuse(http(429, "rate_limit_error", Some(61_000)))).await;
    assert!(
        matches!(
            &error,
            RunError::SummaryFailed { said }
                if said.starts_with("rate_limited: ") && said.contains("it asked to wait 61 s")
        ),
        "the retry rule is the run's own, and a summary request gets it: {error:?}"
    );
}

#[tokio::test]
async fn a_summary_request_to_a_server_that_was_never_there_fails_at_once() {
    let error = refused(Step::refuse(connect())).await;
    assert!(
        matches!(&error, RunError::SummaryFailed { said } if said.starts_with("connect:")),
        "no request of a compaction run was answered, so a lost connection is not waited for: {error:?}"
    );
}

#[tokio::test]
async fn a_summary_request_the_engine_fails_is_named_and_changes_nothing() {
    let error = refused(Step::refuse(http(400, "invalid_request_error", None))).await;
    assert!(
        matches!(&error, RunError::SummaryFailed { said } if said.starts_with("http:")),
        "{error:?}"
    );
    assert!(error.to_string().starts_with("summary_failed: "), "{error}");
}

#[tokio::test]
async fn a_summary_request_too_long_for_the_context_is_named_and_changes_nothing() {
    let error = refused(Step::refuse(http(400, "exceed_context_size_error", None))).await;
    assert!(
        matches!(&error, RunError::SummaryTooLong { said } if said == "refused"),
        "{error:?}"
    );
    assert!(
        error.to_string().starts_with("summary_too_long: "),
        "{error}"
    );
}

#[tokio::test]
async fn a_summary_that_is_empty_is_named_and_changes_nothing() {
    for pieces in [&[][..], &["  \n\t"][..]] {
        let error = refused(Step::reply(pieces)).await;
        assert!(matches!(error, RunError::SummaryEmpty), "{error:?}");
        assert!(error.to_string().starts_with("summary_empty: "));
    }
}

#[tokio::test]
async fn a_summary_that_calls_a_tool_is_named_and_changes_nothing() {
    let error =
        refused(Step::reply(&["I will look"]).calls(&[("c1", "read"), ("c2", "grep")])).await;
    assert!(
        matches!(&error, RunError::SummaryCalled { tools } if tools == "read, grep"),
        "the model's call is named by the tool it wrote: {error:?}"
    );
    assert!(error.to_string().starts_with("summary_called: "));
}

#[tokio::test]
async fn a_summary_with_text_and_a_call_is_not_asked_again() {
    let (error, sent) =
        refused_steps(vec![Step::reply(&["I will look"]).calls(&[("c1", "read")])]).await;
    assert!(
        matches!(&error, RunError::SummaryCalled { tools } if tools == "read"),
        "{error:?}"
    );
    assert_eq!(
        sent, 1,
        "text beside a call is no case the retry covers: one request, and the refusal as before"
    );
}

/// The line the second ask appends to the instruction when the first answer was a call and no text.
const ASK_AGAIN_CALLED: &str = "Answer with the summary as text; call no tool.";

/// The line the second ask appends when the first answer was cut at its length limit.
const ASK_AGAIN_CUT: &str =
    "Keep the summary to 300 words at most. Answer with the summary as text; call no tool.";

/// A summary request answered with a call and no text.
fn call_alone() -> Step {
    Step::reply(&[]).calls(&[("c1", "read")]).usage(900, 880)
}

/// A summary request answered with a summary that stopped at the request's length limit.
fn cut_summary() -> Step {
    Step::reply(&["The user asked about al"])
        .finish("length")
        .usage(900, 880)
}

/// The request the engine saw `at`, as one JSON value.
fn request_at(rig: &Rig, at: usize) -> Value {
    serde_json::from_slice(&rig.engine.seen()[at].body).expect("a request body is JSON")
}

/// `request` with its last message's text replaced by `text`.
fn with_last_text(mut request: Value, text: &str) -> Value {
    let last = request["messages"]
        .as_array_mut()
        .and_then(|messages| messages.last_mut())
        .expect("a request ends with a message");
    last["content"] = Value::String(text.to_owned());
    request
}

/// The compaction the journal's last compaction header holds.
fn compaction_of(entries: &[Arc<Entry>]) -> tongs_core::entry::Compaction {
    let Some(entry) = header_of(entries) else {
        panic!("a compaction header");
    };
    let EntryBody::Header(header) = &entry.body else {
        panic!("a header");
    };
    let Why::Compaction(compaction) = &header.why else {
        panic!("the compaction why");
    };
    compaction.clone()
}

#[tokio::test]
async fn a_summary_that_is_a_call_alone_is_asked_once_more_and_the_second_answer_is_the_summary() {
    let mut steps = three_turns();
    steps.push(call_alone());
    steps.push(summary());
    steps.push(Step::reply(&["<a4> ok"]).usage(80, 0));
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    let before = written(&rig, &session).await;
    let end = session
        .compact(None, token())
        .await
        .expect("the second ask gave a summary");
    assert_eq!((end.stop, end.turns), (Stop::Compacted, 0));
    assert_eq!(
        rig.engine.seen().len(),
        5,
        "three turns, the summary request and the one more ask"
    );

    // The second request is the first with one line more in its last message, and nothing else moved: the messages
    // before it, the tools and every field are the same bytes, so the server's cache of the first holds.
    let first = request_at(&rig, 3);
    let second = request_at(&rig, 4);
    assert_eq!(
        second,
        with_last_text(first.clone(), &format!("{INSTRUCTION}\n{ASK_AGAIN_CALLED}")),
        "the same request, one line appended to the instruction"
    );
    assert_ne!(first, second);

    // The call was never run and never journaled: the journal holds the three turns and the header.
    let after = written(&rig, &session).await;
    assert_eq!(after.len(), before.len() + 1, "{after:?}");
    assert_eq!(after.last(), Some(&"header"));
    let compaction = compaction_of(&rig.entries(session.id()).await);
    assert_eq!(
        compaction.instruction,
        format!("{INSTRUCTION}\n{ASK_AGAIN_CALLED}"),
        "the header keeps the instruction as the answering request carried it"
    );
    assert_eq!(compaction.summary, marked(SUMMARY));
    assert_eq!(
        compaction.usage.reused,
        Reused::Reported {
            prompt: Tokens::new(900),
            cached: Tokens::new(800)
        },
        "and the answering request's own counts"
    );
}

#[tokio::test]
async fn a_summary_that_is_cut_is_asked_once_more_for_a_shorter_one() {
    let mut steps = three_turns();
    steps.push(cut_summary());
    steps.push(summary());
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    let end = session
        .compact(None, token())
        .await
        .expect("the second ask gave a summary");
    assert_eq!(end.stop, Stop::Compacted);
    assert_eq!(rig.engine.seen().len(), 5);
    assert_eq!(
        request_at(&rig, 4),
        with_last_text(
            request_at(&rig, 3),
            &format!("{INSTRUCTION}\n{ASK_AGAIN_CUT}")
        ),
        "the same request, with the line that asks for a shorter summary appended"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        compaction_of(&entries).instruction,
        format!("{INSTRUCTION}\n{ASK_AGAIN_CUT}")
    );
    assert!(
        entries
            .iter()
            .all(|entry| !format!("{:?}", entry.body).contains("asked about al\"")),
        "the cut text is stored nowhere"
    );
}

#[tokio::test]
async fn the_one_more_ask_is_an_event_and_both_requests_counts_are_seen() {
    let mut steps = three_turns();
    steps.push(call_alone());
    steps.push(summary());
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    let mut events = session.events();
    drain(&mut events);
    session.compact(None, token()).await.unwrap();
    let rest = drain(&mut events);
    assert_eq!(
        shape(&rest),
        [
            "run_started compaction",
            "waiting summary",
            "summary_again called",
            "waiting summary",
            "compacted 2",
            "run_ended compacted 0"
        ],
        "the one more ask is named between the two waits, and once"
    );
    let counts: Vec<Reused> = rest
        .iter()
        .filter_map(|event| {
            if let Event::SummaryAgain { usage, .. } | Event::Compacted { usage, .. } = event {
                Some(usage.reused)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        counts,
        [
            Reused::Reported {
                prompt: Tokens::new(900),
                cached: Tokens::new(880)
            },
            Reused::Reported {
                prompt: Tokens::new(900),
                cached: Tokens::new(800)
            }
        ],
        "the first request's counts come with the event and the second's with the compaction"
    );
}

/// Limits whose retries know bloomery's unreadable-call error.
fn unreadable_marked() -> Limits {
    let mut limits = Limits::default();
    limits.retries.unreadable = Some(UnreadableMark::bloomery());
    limits
}

#[tokio::test]
async fn a_call_the_engine_could_not_read_is_asked_again_like_a_call() {
    let mut steps = three_turns();
    steps.push(Step::reply(&[]).ending(End::Error(server_error(
        "server_error",
        "tool-call markup: unclosed arguments",
    ))));
    steps.push(summary());
    let rig = rig().limits(unreadable_marked()).build(steps);
    let session = after_three_turns(&rig).await;
    let mut events = session.events();
    drain(&mut events);
    let end = session.compact(None, token()).await.unwrap();
    assert_eq!(end.stop, Stop::Compacted);
    assert_eq!(
        rig.engine.seen().len(),
        5,
        "the unreadable call is asked once more"
    );
    let again: Vec<Reused> = drain(&mut events)
        .iter()
        .filter_map(|event| {
            if let Event::SummaryAgain { usage, .. } = event {
                Some(usage.reused)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        again,
        [Reused::NotReported],
        "an error carries no counts, and the event says none, not zero"
    );
}

#[tokio::test]
async fn a_person_who_stops_the_one_more_ask_writes_nothing() {
    let (_, control_kinds, control_body) =
        attempted(None, async |_| panic!("the control attempts nothing")).await;
    let (result, kinds_after, body, sent) = attempted_steps(
        vec![call_alone(), Step::hang(&["The user"])],
        async |session| {
            let mut events = session.events();
            drain(&mut events);
            let cancel = token();
            let run = tokio::spawn({
                let (session, cancel) = (session.clone(), cancel.clone());
                async move { session.compact(None, cancel).await }
            });
            wait_for(&mut events, |event| {
                matches!(event, Event::SummaryAgain { .. })
            })
            .await;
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
            within(run).await.unwrap()
        },
    )
    .await;
    let end = result.unwrap().unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 0));
    assert_eq!(sent, 2, "the ask and the one more");
    assert_eq!(kinds_after, control_kinds, "no entry, and no partial");
    assert_eq!(body, control_body, "and the next request is unchanged");
}

/// One row of [`the_second_ask_is_the_last_whatever_the_first_was`]: the two answers and what the error must be.
type Row = (&'static str, Step, Step, fn(&RunError) -> bool);

#[tokio::test]
async fn the_second_ask_is_the_last_whatever_the_first_was() {
    let table: [Row; 5] = [
        (
            "call, call",
            call_alone(),
            call_alone(),
            |error| matches!(error, RunError::SummaryCalled { tools } if tools == "read"),
        ),
        ("call, cut", call_alone(), cut_summary(), |error| {
            matches!(error, RunError::SummaryCut)
        }),
        ("call, empty", call_alone(), Step::reply(&[]), |error| {
            matches!(error, RunError::SummaryEmpty)
        }),
        ("cut, cut", cut_summary(), cut_summary(), |error| {
            matches!(error, RunError::SummaryCut)
        }),
        (
            "cut, call",
            cut_summary(),
            call_alone(),
            |error| matches!(error, RunError::SummaryCalled { tools } if tools == "read"),
        ),
    ];
    for (name, first, second, expected) in table {
        let (error, sent) = refused_steps(vec![first, second]).await;
        assert!(expected(&error), "{name}: {error:?}");
        assert_eq!(
            sent, 2,
            "{name}: one ask and one more, never a third; the error is the second answer's"
        );
    }
}

// ---- the rule: a text that is no summary (design §8, "The second ask") -------------------------------------------------

/// A summary request answered with a tool call written as text: one tagged call and nothing else.
fn marked_alone() -> Step {
    Step::reply(&[
        "<tool_call>\n<function=read>\n<parameter=path>\nsrc/lib.rs\n</parameter>\n</function>\n</tool_call>",
    ])
    .usage(900, 880)
}

/// A summary request answered with a text too short to stand for a conversation: five characters.
fn too_short() -> Step {
    Step::reply(&["Done."]).usage(900, 880)
}

/// A first answer that is no summary, asked once more, and a second that is the summary: what the run did.
async fn mended(first: Step) -> (Rig, Session, Vec<String>) {
    let mut steps = three_turns();
    steps.push(first);
    steps.push(summary());
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    let mut events = session.events();
    drain(&mut events);
    let end = session
        .compact(None, token())
        .await
        .expect("the second ask gave a summary");
    assert_eq!(end.stop, Stop::Compacted, "the second answer is written");
    let rest = shape(&drain(&mut events));
    (rig, session, rest)
}

#[tokio::test]
async fn a_summary_that_is_a_call_written_as_text_is_asked_once_more_and_never_stored() {
    let (rig, session, rest) = mended(marked_alone()).await;
    assert_eq!(
        rest,
        [
            "run_started compaction",
            "waiting summary",
            "summary_again marked",
            "waiting summary",
            "compacted 2",
            "run_ended compacted 0"
        ],
        "the first answer is named as a call written as text, and asked again once"
    );
    assert_eq!(
        rig.engine.seen().len(),
        5,
        "three turns and two summary requests"
    );
    assert_eq!(
        request_at(&rig, 4),
        with_last_text(
            request_at(&rig, 3),
            &format!("{INSTRUCTION}\n{ASK_AGAIN_CALLED}")
        ),
        "a session that lists no tool has none to withhold: the second ask is the first with the one line, as for a call"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        compaction_of(&entries).summary,
        marked(SUMMARY),
        "the stored summary is the second answer's"
    );
    assert!(
        entries
            .iter()
            .all(|entry| !format!("{:?}", entry.body).contains("src/lib.rs")),
        "the markup the first answer was is stored nowhere"
    );
}

#[tokio::test]
async fn a_summary_that_is_too_short_is_asked_once_more_and_never_stored() {
    let (rig, session, rest) = mended(too_short()).await;
    assert!(
        rest.contains(&"summary_again short".to_owned()),
        "the first answer is named too short: {rest:?}"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(compaction_of(&entries).summary, marked(SUMMARY));
    assert!(
        entries
            .iter()
            .all(|entry| !format!("{:?}", entry.body).contains("Done.")),
        "the short answer is stored nowhere"
    );
}

#[tokio::test]
async fn a_summary_that_only_names_a_tool_is_a_summary_and_is_not_asked_again() {
    let text = "The user asked to fix the read tool; the tests pass now and the next step is the changelog.";
    let (result, kinds_after, _, sent) = attempted_steps(
        vec![Step::reply(&[text]).usage(900, 880)],
        async |session| session.compact(None, token()).await,
    )
    .await;
    assert_eq!(
        sent, 1,
        "one request: the rule reads what is left, not whether a tool is named"
    );
    assert!(result.unwrap().is_ok(), "written as the summary");
    assert_eq!(kinds_after.last(), Some(&"header"), "{kinds_after:?}");
}

#[tokio::test]
async fn the_second_ask_is_final_for_the_rule_too() {
    let table: [Row; 7] = [
        (
            "marked, marked",
            marked_alone(),
            marked_alone(),
            |error| matches!(error, RunError::SummaryCalled { tools } if tools == "written as text"),
        ),
        ("marked, short", marked_alone(), too_short(), |error| {
            matches!(error, RunError::SummaryShort { chars: 5 })
        }),
        ("short, short", too_short(), too_short(), |error| {
            matches!(error, RunError::SummaryShort { chars: 5 })
        }),
        (
            "short, call",
            too_short(),
            call_alone(),
            |error| matches!(error, RunError::SummaryCalled { tools } if tools == "read"),
        ),
        (
            "call, marked",
            call_alone(),
            marked_alone(),
            |error| matches!(error, RunError::SummaryCalled { tools } if tools == "written as text"),
        ),
        ("cut, short", cut_summary(), too_short(), |error| {
            matches!(error, RunError::SummaryShort { chars: 5 })
        }),
        ("marked, empty", marked_alone(), Step::reply(&[]), |error| {
            matches!(error, RunError::SummaryEmpty)
        }),
    ];
    for (name, first, second, expected) in table {
        let (error, sent) = refused_steps(vec![first, second]).await;
        assert!(expected(&error), "{name}: {error:?}");
        assert_eq!(
            sent, 2,
            "{name}: one ask and one more, never a third; the error is the second answer's, and nothing is written"
        );
    }
    let error = refused_steps(vec![too_short(), too_short()]).await.0;
    assert!(
        error.to_string().starts_with("summary_short: "),
        "the refusal is named for the person: {error}"
    );
}

/// The two summary requests' bodies of a session that lists the built-in tools, whose engine answers the first with `first`
/// and the second with the summary.
async fn two_asks_with_tools(first: Step) -> (Value, Value) {
    let dir = TempDir::new("summary-asks");
    let mut steps = three_turns();
    steps.push(first);
    steps.push(summary());
    let rig = rig().tools(Arc::new(AllowAll)).build(steps);
    let session = rig
        .harness
        .new_session(tool_spec(&dir).system("You are terse."))
        .await
        .unwrap();
    for text in ["<q1> alpha", "<q2> beta", "<q3> gamma"] {
        session.prompt(typed(text), token()).await.unwrap();
    }
    session.compact(None, token()).await.unwrap();
    assert_eq!(
        rig.engine.seen().len(),
        5,
        "three turns and two summary requests"
    );
    (request_at(&rig, 3), request_at(&rig, 4))
}

#[tokio::test]
async fn the_second_ask_withholds_the_tools_after_a_call_or_a_rejected_text_and_not_after_a_cut() {
    for (name, first) in [
        ("call", call_alone()),
        ("call written as text", marked_alone()),
        ("too short", too_short()),
    ] {
        let (first, second) = two_asks_with_tools(first).await;
        assert!(
            first.get("tool_choice").is_none() && first.get("tools").is_some(),
            "{name}: the first ask lists the tools and sends no tool_choice"
        );
        let mut expected = with_last_text(first, &format!("{INSTRUCTION}\n{ASK_AGAIN_CALLED}"));
        expected["tool_choice"] = Value::String("none".to_owned());
        assert_eq!(
            second, expected,
            "{name}: the second ask is the first with one line and tool_choice none, and nothing else"
        );
    }
    let (first, second) = two_asks_with_tools(cut_summary()).await;
    assert_eq!(
        second,
        with_last_text(first, &format!("{INSTRUCTION}\n{ASK_AGAIN_CUT}")),
        "a cut summary was no call: its second ask asks for a shorter one and withholds nothing"
    );
}

/// The `reasoning_budget` each request the engine saw carried, in order.
fn budgets(rig: &Rig) -> Vec<Option<i64>> {
    (0..rig.engine.seen().len())
        .map(|at| {
            request_at(rig, at)
                .get("reasoning_budget")
                .map(|v| v.as_i64().unwrap())
        })
        .collect()
}

#[tokio::test]
async fn a_summary_request_carries_the_sessions_thinking_budget_like_any_request() {
    let mut steps = three_turns();
    steps.push(call_alone());
    steps.push(summary());
    let rig = rig().build(steps);
    let session = rig
        .harness
        .new_session(
            SessionSpec::new()
                .system("You are terse.")
                .reasoning(Reasoning {
                    effort: None,
                    thinking: None,
                    budget: Some(ReasoningBudget::Tokens(4096)),
                    budget_field: None,
                }),
        )
        .await
        .unwrap();
    for text in ["<q1> alpha", "<q2> beta", "<q3> gamma"] {
        session.prompt(typed(text), token()).await.unwrap();
    }
    session.compact(None, token()).await.unwrap();
    assert_eq!(
        budgets(&rig),
        [Some(4096); 5],
        "the three turns, the summary request and the second ask all carry the session's budget: a summary cannot think without it"
    );
    let body = String::from_utf8_lossy(&rig.engine.seen()[3].body).into_owned();
    let turn = String::from_utf8_lossy(&rig.engine.seen()[2].body).into_owned();
    let place = |body: &str| {
        body.find("\"reasoning_budget\":4096")
            .map(|at| body[..at].matches(',').count())
    };
    assert_eq!(
        place(&body),
        place(&turn),
        "and in the same place among the request's own fields, so the request differs from an ordinary one by its messages alone"
    );
}

#[tokio::test]
async fn a_summary_request_of_a_session_with_no_budget_carries_none() {
    let mut steps = three_turns();
    steps.push(summary());
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    session.compact(None, token()).await.unwrap();
    assert_eq!(
        budgets(&rig),
        [None; 4],
        "no field is added to a summary request that no request of the session carries"
    );
}

#[tokio::test]
async fn a_summary_cut_at_the_length_limit_is_named_and_changes_nothing() {
    // Two cuts: the first is asked again for a shorter summary, and the second ends it.
    let (error, _) = refused_steps(vec![
        Step::reply(&["The user asked about al"]).finish("length"),
        Step::reply(&["The user asked about al"]).finish("length"),
    ])
    .await;
    assert!(matches!(error, RunError::SummaryCut), "{error:?}");
    assert!(error.to_string().starts_with("summary_cut: "));
}

#[tokio::test]
async fn a_stream_that_breaks_in_the_summary_is_named_and_changes_nothing() {
    let error = refused(
        Step::reply(&["The user"]).ending(End::Error(server_error("server_error", "boom"))),
    )
    .await;
    assert!(
        matches!(&error, RunError::SummaryFailed { said } if said.contains("boom")),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_compaction_the_person_stops_writes_nothing_and_the_session_is_as_before() {
    let (_, control_kinds, control_body) =
        attempted(None, async |_| panic!("the control attempts nothing")).await;
    let (result, kinds_after, body) = attempted(Some(Step::hang(&["The user"])), async |session| {
        let mut events = session.events();
        drain(&mut events);
        let cancel = token();
        let run = tokio::spawn({
            let (session, cancel) = (session.clone(), cancel.clone());
            async move { session.compact(None, cancel).await }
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
        let end = within(run).await.unwrap();
        let rest = drain(&mut events);
        assert_eq!(
            shape(&rest),
            ["run_ended cancelled 0"],
            "the run ends cancelled, and nothing says a compaction happened"
        );
        end
    })
    .await;
    let end = result.unwrap().unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 0));
    assert_eq!(kinds_after, control_kinds, "no entry, and no partial");
    assert_eq!(body, control_body, "and the next request is unchanged");
}

#[tokio::test]
async fn a_token_that_fired_before_the_run_sends_no_request() {
    let rig = rig().build(three_turns());
    let session = after_three_turns(&rig).await;
    let cancel = token();
    cancel.cancel();
    let end = session.compact(None, cancel).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 0));
    assert_eq!(rig.engine.seen().len(), 3, "no summary request was sent");
    assert_eq!(written(&rig, &session).await.len(), 7);
}

#[tokio::test]
async fn a_session_with_fewer_than_two_turns_has_nothing_to_compact() {
    let rig = rig().build(vec![Step::reply(&["<a1> ok"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    // No turn at all, then one: the kept turn would be all there is.
    let first = session.compact(None, token()).await.unwrap_err();
    assert!(
        matches!(first, RunError::NothingToCompact { .. }),
        "{first:?}"
    );
    session.prompt(typed("<q1>"), token()).await.unwrap();
    let error = session.compact(None, token()).await.unwrap_err();
    assert!(
        matches!(error, RunError::NothingToCompact { .. }),
        "{error:?}"
    );
    assert!(error.to_string().starts_with("nothing_to_compact: "));
    assert_eq!(
        written(&rig, &session).await,
        ["header", "user", "assistant"]
    );
    assert_eq!(rig.engine.seen().len(), 1, "no summary request was sent");
}

#[tokio::test]
async fn right_after_a_compaction_the_kept_turn_alone_is_nothing_to_compact() {
    let mut steps = three_turns();
    steps.push(summary());
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    session.compact(None, token()).await.unwrap();
    let error = session.compact(None, token()).await.unwrap_err();
    assert!(
        matches!(error, RunError::NothingToCompact { .. }),
        "{error:?}"
    );
    assert_eq!(rig.engine.seen().len(), 4);
}

#[tokio::test]
async fn a_second_compaction_counts_the_turns_the_projection_sends_and_cuts_after_them() {
    let mut steps = three_turns();
    steps.push(summary());
    steps.push(Step::reply(&["<a4> ok"]).usage(80, 0));
    steps.push(Step::reply(&["<a5> ok"]).usage(90, 0));
    steps.push(Step::reply(&[SECOND_SUMMARY]).usage(700, 0));
    steps.push(Step::reply(&["<a6> ok"]).usage(50, 0));
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    let mut events = session.events();
    session.compact(None, token()).await.unwrap();
    session.prompt(typed("<q4> delta"), token()).await.unwrap();
    session
        .prompt(typed("<q5> epsilon"), token())
        .await
        .unwrap();
    drain(&mut events);
    session.compact(None, token()).await.unwrap();
    let rest = drain(&mut events);
    assert_eq!(
        shape(&rest),
        [
            "run_started compaction",
            "waiting summary",
            "compacted 2",
            "run_ended compacted 0"
        ],
        "q3 and q4 are summarized, q1 and q2 already were"
    );
    let entries = rig.entries(session.id()).await;
    let EntryBody::Header(header) = &header_of(&entries).unwrap().body else {
        panic!("a header");
    };
    let Why::Compaction(second) = &header.why else {
        panic!("a compaction");
    };
    let q5 = entries
        .iter()
        .find(|entry| matches!(&entry.body, EntryBody::User(user) if user.text == "<q5> epsilon"))
        .unwrap();
    assert_eq!(second.tail_start, q5.id);
    // The second summary request held the first summary, the first kept turn and the turn after it: not the turn the
    // second compaction keeps (RE-PIN 2026-12-11, the review's S2: the summary request is the projection before the kept
    // turn, so `<q5>`, which the line used to require, is now what it must not hold).
    let seen = rig.engine.seen();
    let request = String::from_utf8_lossy(&seen[6].body).into_owned();
    assert!(request.contains(SUMMARY) && request.contains("<q3>") && request.contains("<q4>"));
    assert!(!request.contains("<q1>") && !request.contains("<q2>") && !request.contains("<q5>"));
    session.prompt(typed("<q6> zeta"), token()).await.unwrap();
    let body = last_body(&rig);
    assert!(body.contains(SECOND_SUMMARY) && body.contains("<q5> epsilon"));
    assert!(
        !body.contains(SUMMARY) && !body.contains("<q3>") && !body.contains("<q4>"),
        "the first summary and the turns the second one covers are not sent: {body}"
    );
}

/// What the engine says to a request longer than its context.
fn too_long() -> Step {
    Step::refuse(http(400, "exceed_context_size_error", None))
}

/// Three turns, then a fourth prompt the engine refuses as too long: the path ends in the person's message, which has
/// no answer. The steps the script needs after that are the caller's.
async fn refused_new_prompt(rig: &Rig) -> Session {
    let session = after_three_turns(rig).await;
    let error = session
        .prompt(typed("<q4> delta"), token())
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
}

/// The script of [`refused_new_prompt`] up to the compaction, and what a run on the compacted history answers.
fn refused_new_prompt_script() -> Vec<Step> {
    let mut steps = three_turns();
    steps.extend([
        too_long(),
        summary(),
        Step::reply(&["<a4> ok"]).usage(80, 0),
    ]);
    steps
}

/// Two turns, then a third whose first request is answered with a call (the session has no such tool, so its result is
/// an error the model reads) and whose second the engine refuses as too long: the path ends in the call's result.
async fn refused_tool_loop(rig: &Rig) -> Session {
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("You are terse."))
        .await
        .unwrap();
    for text in ["<q1> alpha", "<q2> beta"] {
        session.prompt(typed(text), token()).await.unwrap();
    }
    let error = session
        .prompt(typed("<q3> gamma"), token())
        .await
        .unwrap_err();
    assert!(matches!(error, RunError::ContextFull { .. }), "{error:?}");
    session
}

/// The script of [`refused_tool_loop`] up to the compaction, and what a run on the compacted history answers.
fn refused_tool_loop_script() -> Vec<Step> {
    vec![
        Step::reply(&["<a1> ok"]).usage(20, 0),
        Step::reply(&["<a2> ok"]).usage(40, 20),
        Step::reply(&["<r3> let me look"]).calls(&[("c1", "read")]),
        too_long(),
        summary(),
        Step::reply(&["<a3> ok"]).usage(80, 0),
    ]
}

/// The compaction event of a run's events.
fn compacted_in(events: &[Event]) -> (u32, Kept) {
    let Some(Event::Compacted {
        summarized, kept, ..
    }) = events.iter().find(|e| matches!(e, Event::Compacted { .. }))
    else {
        panic!("a compacted event: {}", shape(events).join(", "));
    };
    (*summarized, *kept)
}

/// Where each text first appears in `body`, in the order given; every one must be there.
fn in_order(body: &str, texts: &[&str]) {
    let mut from = 0;
    for text in texts {
        let Some(found) = body[from..].find(text) else {
            panic!("{text:?} is not in the request after byte {from}: {body}");
        };
        from += found + text.len();
    }
}

#[tokio::test]
async fn a_new_prompt_the_engine_refused_as_too_long_is_compacted_and_left_unfinished() {
    let rig = rig().build(refused_new_prompt_script());
    let session = refused_new_prompt(&rig).await;
    let before = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&before).last(),
        Some(&"user"),
        "the path ends in the person's message, which has no answer"
    );
    let mut events = session.events();
    drain(&mut events);
    let end = session.compact(None, token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Compacted, 0));
    let rest = drain(&mut events);
    assert_eq!(
        shape(&rest),
        [
            "run_started compaction",
            "waiting summary",
            "compacted 3",
            "run_ended compacted 0"
        ],
        "the turns before the unfinished one are summarized"
    );
    assert_eq!(compacted_in(&rest), (3, Kept::Unfinished));
    let entries = rig.entries(session.id()).await;
    assert_eq!(entries.len(), before.len() + 1, "one entry is appended");
    assert_eq!(
        &entries[..before.len()],
        &before[..],
        "and none before it is touched"
    );
    let q4 = &entries[before.len() - 1];
    let EntryBody::Header(header) = &entries[before.len()].body else {
        panic!("the compaction is a header entry");
    };
    let Why::Compaction(compaction) = &header.why else {
        panic!("with the compaction why: {:?}", header.why);
    };
    assert_eq!(
        compaction.tail_start, q4.id,
        "the unfinished turn is the kept turn, whole"
    );
    rig.path_is_whole(session.id()).await;

    // The summary request: the three turns before the kept one and the instruction. The kept turn, which is what did
    // not fit, is not in it, so it is a prefix of what the engine read before.
    let seen = rig.engine.seen();
    let asked = seen.last().expect("the summary request was sent");
    assert_eq!(asked.messages, 8, "system, three turns, the instruction");
    let body = String::from_utf8_lossy(&asked.body).into_owned();
    assert!(
        body.contains("<q3> gamma") && body.contains("<a3> ok"),
        "it holds the history it summarizes: {body}"
    );
    assert!(
        !body.contains("<q4>"),
        "and not the turn that did not fit: {body}"
    );
    assert!(asked.last.contains("Summarize the conversation so far"));

    // The turn is still unfinished, and resuming it sends the summary and the kept message, and nothing before them.
    let end = session.resume_run(token()).await.unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    let seen = rig.engine.seen();
    assert_eq!(
        seen.last().unwrap().messages,
        2,
        "system, and one user message"
    );
    let body = last_body(&rig);
    in_order(
        &body,
        &[
            "Summary of the earlier conversation",
            SUMMARY,
            "End of the summary",
            "<q4> delta",
        ],
    );
    for gone in ["<q1>", "<a1>", "<q2>", "<a2>", "<q3>", "<a3>"] {
        assert!(
            !body.contains(gone),
            "the request leaves {gone:?} out: {body}"
        );
    }
}

#[tokio::test]
async fn a_message_sent_after_the_compaction_of_an_unfinished_turn_goes_on_from_it() {
    let rig = rig().build(refused_new_prompt_script());
    let session = refused_new_prompt(&rig).await;
    session.compact(None, token()).await.unwrap();
    session.prompt(typed("<q5> go on"), token()).await.unwrap();
    let body = last_body(&rig);
    assert_eq!(
        rig.engine.seen().last().unwrap().messages,
        2,
        "the unfinished message and the new one are one user message after the summary, as any two in a row are (D12)"
    );
    in_order(
        &body,
        &[
            "Summary of the earlier conversation",
            SUMMARY,
            "End of the summary",
            "<q4> delta",
            "<q5> go on",
        ],
    );
}

#[tokio::test]
async fn a_tool_loop_the_engine_refused_as_too_long_is_compacted_with_its_pairs_whole_and_left_unfinished()
 {
    let rig = rig().build(refused_tool_loop_script());
    let session = refused_tool_loop(&rig).await;
    let before = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&before).last(),
        Some(&"tool"),
        "the path ends in a call's result: {:?}",
        kinds(&before)
    );
    let mut events = session.events();
    drain(&mut events);
    session.compact(None, token()).await.unwrap();
    let rest = drain(&mut events);
    assert_eq!(compacted_in(&rest), (2, Kept::Unfinished));
    let entries = rig.entries(session.id()).await;
    assert_eq!(entries.len(), before.len() + 1);
    let q3 = entries
        .iter()
        .find(|entry| matches!(&entry.body, EntryBody::User(user) if user.text == "<q3> gamma"))
        .expect("the third prompt is on the path");
    let EntryBody::Header(header) = &entries[before.len()].body else {
        panic!("the compaction is a header entry");
    };
    let Why::Compaction(compaction) = &header.why else {
        panic!("with the compaction why: {:?}", header.why);
    };
    assert_eq!(
        compaction.tail_start, q3.id,
        "the cut is before the turn's first message: the call and its result are both kept"
    );
    rig.path_is_whole(session.id()).await;

    // The summary request holds the two turns before it, and not the call, its result or the message that began them.
    let seen = rig.engine.seen();
    let asked = seen.last().expect("the summary request was sent");
    assert_eq!(asked.messages, 6, "system, two turns, the instruction");
    let body = String::from_utf8_lossy(&asked.body).into_owned();
    assert!(body.contains("<q2> beta"), "{body}");
    for gone in ["<q3>", "<r3>", "\"c1\""] {
        assert!(
            !body.contains(gone),
            "the request leaves {gone:?} out: {body}"
        );
    }

    // Resumed, the turn is sent whole: the summary and its message, then the call and its result, in that order.
    session.resume_run(token()).await.unwrap();
    assert_eq!(
        rig.engine.seen().last().unwrap().messages,
        4,
        "system, one user message, the answer with its call, its result"
    );
    let body = last_body(&rig);
    in_order(
        &body,
        &[
            "Summary of the earlier conversation",
            SUMMARY,
            "<q3> gamma",
            "<r3> let me look",
            "\"id\":\"c1\"",
            "\"tool_call_id\":\"c1\"",
        ],
    );
    for gone in ["<q1>", "<a1>", "<q2>", "<a2>"] {
        assert!(
            !body.contains(gone),
            "the request leaves {gone:?} out: {body}"
        );
    }
}

/// The script of [`refused_tool_loop`], then a fourth prompt the engine refuses too, then the compaction and what a run on
/// the compacted history answers.
fn refused_twice_script() -> Vec<Step> {
    let mut steps = vec![
        Step::reply(&["<a1> ok"]).usage(20, 0),
        Step::reply(&["<a2> ok"]).usage(40, 20),
        Step::reply(&["<r3> let me look"]).calls(&[("c1", "read")]),
        too_long(),
        too_long(),
    ];
    steps.extend([summary(), Step::reply(&["<a4> ok"]).usage(80, 0)]);
    steps
}

#[tokio::test]
async fn a_message_sent_after_a_refused_tool_loop_is_refused_too_and_the_compaction_still_works() {
    // T2 of the real-engine report (2026-12): after `context_full`, the person sent another message, which opened a turn
    // of its own (the path ended in a tool result), so the last turn was the new message and the summary request held the
    // refused tool loop before it: the engine refused that too, and `/compact` failed with `summary_too_long` while the
    // refusal still advised it. The turn that holds a result the engine has not read in an answered request is kept.
    let rig = rig().build(refused_twice_script());
    let session = refused_tool_loop(&rig).await;
    let error = session
        .prompt(typed("<q4> delta"), token())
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
        "the message is refused as too long, and `/compact` is the way out the refusal names, which the work below shows it is: {error:?}"
    );
    let before = rig.entries(session.id()).await;
    let mut events = session.events();
    drain(&mut events);
    session.compact(None, token()).await.unwrap();
    let rest = drain(&mut events);
    assert_eq!(
        compacted_in(&rest),
        (2, Kept::Unfinished),
        "the two answered turns are summarized; the loop and the message after it are kept"
    );
    let entries = rig.entries(session.id()).await;
    let q3 = entries
        .iter()
        .find(|entry| matches!(&entry.body, EntryBody::User(user) if user.text == "<q3> gamma"))
        .expect("the third prompt is on the path");
    let EntryBody::Header(header) = &entries[before.len()].body else {
        panic!("the compaction is a header entry");
    };
    let Why::Compaction(compaction) = &header.why else {
        panic!("with the compaction why: {:?}", header.why);
    };
    assert_eq!(
        compaction.tail_start, q3.id,
        "the cut is before the loop, not before the message that came after it"
    );
    let seen = rig.engine.seen();
    let asked = seen.last().expect("the summary request was sent");
    let body = String::from_utf8_lossy(&asked.body).into_owned();
    for gone in ["<q3>", "<r3>", "\"c1\"", "<q4>"] {
        assert!(
            !body.contains(gone),
            "the summary request leaves {gone:?} out: {body}"
        );
    }
    session.resume_run(token()).await.unwrap();
    let body = last_body(&rig);
    in_order(
        &body,
        &[
            SUMMARY,
            "<q3> gamma",
            "<r3> let me look",
            "\"tool_call_id\":\"c1\"",
            "<q4> delta",
        ],
    );
}

#[tokio::test]
async fn a_session_compacted_while_unfinished_sends_the_same_request_reopened_as_live() {
    async fn request_after(reopen: bool, tool_loop: bool) -> (Vec<u8>, PrefixDigest) {
        let (rig, started) = if tool_loop {
            let rig = rig().build(refused_tool_loop_script());
            let session = refused_tool_loop(&rig).await;
            (rig, session)
        } else {
            let rig = rig().build(refused_new_prompt_script());
            let session = refused_new_prompt(&rig).await;
            (rig, session)
        };
        let mut session = started;
        session.compact(None, token()).await.unwrap();
        if reopen {
            let id = session.id();
            drop(session);
            session = rig.harness.open_session(&id).await.unwrap();
        }
        session.resume_run(token()).await.unwrap();
        let seen = rig.engine.seen();
        let last = seen.last().unwrap();
        (last.body.clone(), last.digest)
    }
    for tool_loop in [false, true] {
        let live = request_after(false, tool_loop).await;
        let reopened = request_after(true, tool_loop).await;
        assert_eq!(
            String::from_utf8_lossy(&live.0),
            String::from_utf8_lossy(&reopened.0),
            "the bytes of the request are the same, live and reopened (tool loop: {tool_loop})"
        );
        assert_eq!(
            live.1, reopened.1,
            "and so is its prefix digest (tool loop: {tool_loop})"
        );
    }
}

#[tokio::test]
async fn one_turn_alone_that_does_not_fit_has_nothing_before_it_and_the_row_names_the_real_ways_out()
 {
    for tool_loop in [false, true] {
        let steps = if tool_loop {
            vec![
                Step::reply(&["<r1> let me look"]).calls(&[("c1", "read")]),
                too_long(),
            ]
        } else {
            vec![too_long()]
        };
        let rig = rig().build(steps);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        let error = session.prompt(typed("<q1>"), token()).await.unwrap_err();
        assert!(matches!(error, RunError::ContextFull { .. }), "{error:?}");
        let before = written(&rig, &session).await;
        let sent = rig.engine.seen().len();
        let error = session.compact(None, token()).await.unwrap_err();
        assert!(
            matches!(error, RunError::LastTurnAlone { .. }),
            "(tool loop: {tool_loop}) {error:?}"
        );
        let text = error.to_string();
        assert!(text.starts_with("nothing_to_compact: "), "{text}");
        let refusal = tongs_core::events::Refusal::of(&error);
        assert_eq!(refusal.name(), Some("nothing_to_compact"));
        let next = refusal.next_step().expect("the row names a next step");
        for way in ["branch from an earlier turn", "/new", "a larger context"] {
            assert!(next.contains(way), "the next step names {way:?}: {next}");
        }
        assert!(
            !text.contains("/compact"),
            "it does not send the person back to `/compact`, which is what led here: {text}"
        );
        assert_eq!(written(&rig, &session).await, before, "nothing was written");
        assert_eq!(rig.engine.seen().len(), sent, "and no request was sent");
    }
}

#[tokio::test]
async fn right_after_the_compaction_of_an_unfinished_turn_that_turn_alone_is_what_there_is() {
    let rig = rig().build(refused_new_prompt_script());
    let session = refused_new_prompt(&rig).await;
    session.compact(None, token()).await.unwrap();
    let sent = rig.engine.seen().len();
    let error = session.compact(None, token()).await.unwrap_err();
    assert!(
        matches!(error, RunError::LastTurnAlone { .. }),
        "the kept turn has no answer yet, so it is not the short history of `nothing_to_compact`: {error:?}"
    );
    assert_eq!(rig.engine.seen().len(), sent, "no request was sent");
}

#[tokio::test]
async fn after_a_compaction_that_kept_an_answered_turn_there_is_nothing_to_resume() {
    let mut steps = three_turns();
    steps.push(summary());
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    session.compact(None, token()).await.unwrap();
    let error = session.resume_run(token()).await.unwrap_err();
    assert!(
        matches!(
            &error,
            RunError::NothingToResume {
                last: Kind::Header,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(rig.engine.seen().len(), 4, "no request was sent");
}

/// The `max_tokens` the compaction request of three turns carried, when the session asks for `own` and the caller for
/// `limit`.
async fn summary_max_tokens(own: Option<u64>, limit: Option<u64>) -> Option<u64> {
    let mut steps = three_turns();
    steps.push(summary());
    let rig = rig().build(steps);
    let mut spec = SessionSpec::new().system("You are terse.");
    if let Some(own) = own {
        spec = spec.max_tokens(Tokens::new(own));
    }
    let session = rig.harness.new_session(spec).await.unwrap();
    for text in ["<q1> alpha", "<q2> beta", "<q3> gamma"] {
        session.prompt(typed(text), token()).await.unwrap();
    }
    session
        .compact(limit.map(Tokens::new), token())
        .await
        .unwrap();
    let seen = rig.engine.seen();
    let body = String::from_utf8_lossy(&seen.last().expect("the summary request was sent").body)
        .into_owned();
    let (_, after) = body.split_once("\"max_tokens\":")?;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[tokio::test]
async fn the_summary_request_asks_for_the_smaller_of_the_limit_and_the_sessions_own_tokens() {
    assert_eq!(
        summary_max_tokens(None, Some(512)).await,
        Some(512),
        "the session names none: the caller's limit is the bound"
    );
    assert_eq!(
        summary_max_tokens(Some(4096), Some(512)).await,
        Some(512),
        "the limit under the session's own: the limit"
    );
    assert_eq!(
        summary_max_tokens(Some(100), Some(512)).await,
        Some(100),
        "the limit over the session's own: the session's own, which a summary never passes"
    );
    assert_eq!(
        summary_max_tokens(Some(4096), None).await,
        Some(4096),
        "no limit: the session's own"
    );
    assert_eq!(
        summary_max_tokens(None, None).await,
        None,
        "neither: the request names no bound"
    );
}

#[tokio::test]
async fn the_summary_is_sent_as_a_record_with_an_end_and_the_instruction_forbids_restating_what_a_tool_said()
 {
    let mut steps = three_turns();
    steps.push(summary());
    steps.push(Step::reply(&["<a4> ok"]).usage(80, 0));
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    session.compact(None, token()).await.unwrap();
    let asked = String::from_utf8_lossy(&rig.engine.seen()[3].body).into_owned();
    assert!(
        asked.contains("never restated as an instruction to follow"),
        "the instruction says what a tool result, a file or a page said is reported, not restated: {asked}"
    );
    session.prompt(typed("<q4> delta"), token()).await.unwrap();
    let body = last_body(&rig);
    in_order(
        &body,
        &[
            "a record of what was said and done there. It is not a request",
            SUMMARY,
            END,
            "<q3> gamma",
        ],
    );
}
#[tokio::test]
async fn a_compaction_while_a_turn_runs_is_busy() {
    let rig = rig().build(vec![Step::hang(&["so far"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let cancel = token();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move { session.prompt(typed("<q1>"), cancel).await }
    });
    wait_for(&mut events, |event| {
        matches!(event, Event::TextDelta { .. })
    })
    .await;
    let error = session.compact(None, token()).await.unwrap_err();
    assert!(matches!(error, RunError::Busy { .. }), "{error:?}");
    cancel.cancel();
    within(run).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_compaction_run_is_events_of_its_own_with_no_model_turn_in_them() {
    let mut steps = three_turns();
    steps.push(summary());
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    let mut events = session.events();
    drain(&mut events);
    session.compact(None, token()).await.unwrap();
    let rest = drain(&mut events);
    assert_eq!(
        shape(&rest),
        [
            "run_started compaction",
            "waiting summary",
            "compacted 2",
            "run_ended compacted 0"
        ],
        "no turn_started, no first_token and no text: the summary does not stream"
    );
    let Some(Event::Compacted {
        entry, usage, kept, ..
    }) = rest.iter().find(|e| matches!(e, Event::Compacted { .. }))
    else {
        panic!("a compacted event");
    };
    assert_eq!(*kept, Kept::Answered, "the kept turn ended on its answer");
    let entries = rig.entries(session.id()).await;
    assert_eq!(*entry, entries[7].id, "the event names the header it wrote");
    assert_eq!(
        usage.reused,
        Reused::Reported {
            prompt: Tokens::new(900),
            cached: Tokens::new(800)
        }
    );
}

#[tokio::test]
async fn a_branch_from_before_the_cut_sends_its_own_history_and_the_main_head_still_sends_the_summary()
 {
    let mut steps = three_turns();
    steps.push(summary());
    steps.push(Step::reply(&["<b1> ok"]));
    steps.push(Step::reply(&["<a4> ok"]));
    let rig = rig().build(steps);
    let session = after_three_turns(&rig).await;
    session.compact(None, token()).await.unwrap();
    let entries = rig.entries(session.id()).await;
    // The answer to the first turn: before the cut, and before the compaction header on the path.
    let a1 = &entries[2];
    assert_eq!(a1.kind(), Kind::Assistant);
    session
        .branch(a1.id, HeadName::new("early").unwrap())
        .await
        .unwrap();
    session.prompt(typed("<qb> side"), token()).await.unwrap();
    let body = last_body(&rig);
    assert!(
        body.contains("<q1> alpha") && body.contains("<a1> ok") && body.contains("<qb> side"),
        "the branch sends its own history: {body}"
    );
    assert!(
        !body.contains("Summary of the earlier conversation") && !body.contains("<q2>"),
        "and neither the summary nor what came after its cut: {body}"
    );
    session.switch(&HeadName::main()).await.unwrap();
    session.prompt(typed("<q4> delta"), token()).await.unwrap();
    let body = last_body(&rig);
    assert!(
        body.contains(SUMMARY) && body.contains("<q3> gamma") && !body.contains("<q1>"),
        "the head the compaction was made on still sends it: {body}"
    );
}
