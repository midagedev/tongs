//! The exit table, the `result` object and the summary line of a headless run.

use std::num::NonZeroU64;

use serde_json::Value;
use tongs_core::engine::{CallId, ToolName};
use tongs_core::events::{CallOutcome, Event, TurnEnd};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::Stop;
use tongs_core::units::Tokens;

use super::{Bounds, Cause, Compaction, Ended, RESULT, Report, exit_of};
use crate::exit::Exit;
use crate::player::Incomplete;

const SECONDS: NonZeroU64 = NonZeroU64::MIN;

/// A whole answer.
const WHOLE: Result<(), Incomplete> = Ok(());

/// A run cut by `--max-turns`.
const CUT: Result<(), Incomplete> = Err(Incomplete::Stopped(Stop::TurnLimit));

#[test]
fn the_exit_is_read_off_one_table_in_the_order_of_what_outranks_what() {
    let signal = Some(Cause::Signal(Exit::Terminated));
    let timeout = Some(Cause::Timeout(SECONDS));
    let table = [
        // A signal outranks everything, even a whole answer with refusals.
        (signal, WHOLE, 0, Exit::Terminated),
        (signal, CUT, 3, Exit::Terminated),
        // The timeout outranks what the cut run would have been.
        (timeout, WHOLE, 2, Exit::TimedOut),
        (timeout, CUT, 0, Exit::TimedOut),
        // No outside cause: the bound the run reached, then the refusals, then nothing.
        (None, CUT, 0, Exit::Incomplete),
        (None, CUT, 4, Exit::Incomplete),
        (None, WHOLE, 1, Exit::Refused),
        (None, WHOLE, 0, Exit::Ok),
    ];
    for (cause, whole, refused, want) in table {
        assert_eq!(
            exit_of(cause, &whole, refused),
            want,
            "{cause:?} {whole:?} {refused}"
        );
    }
}

fn tally_with_one_refusal() -> crate::headless::tally::Tally {
    let mut tally = crate::headless::tally::Tally::default();
    tally.see(&Event::TurnStarted { turn: 1 });
    tally.see(&Event::TextDelta {
        text: "done".into(),
    });
    tally.see(&Event::TurnEnded {
        turn: 1,
        entry: EntryId::from_bytes([1; 16]),
        end: TurnEnd::Answered { finish: None },
        usage: Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(120),
                cached: Tokens::new(100),
            },
            completion: Some(Tokens::new(9)),
        },
        reread: None,
        verdict: Verdict::NoFloor,
    });
    tally.see(&Event::CallFinished {
        call: CallId::new("c"),
        tool: ToolName::new("write"),
        entry: EntryId::from_bytes([2; 16]),
        outcome: CallOutcome::Rejected {
            why: "needs_approval: write a.txt asks".to_owned(),
            remembered: false,
        },
    });
    tally
}

fn report(tally: &crate::headless::tally::Tally) -> Report<'_> {
    Report {
        session: Some(SessionId::from_bytes([7; 16])),
        ended: Ended::Stopped(Stop::EndTurn),
        cause: None,
        exit: Exit::Refused,
        bounds: Bounds {
            max_turns: 24,
            timeout: Some(SECONDS),
            repeats: 2,
            slips: 2,
        },
        compaction: Compaction::NotDue,
        error: None,
        tally,
    }
}

#[test]
fn the_result_names_the_stop_the_exit_the_counts_and_every_bound() {
    let tally = tally_with_one_refusal();
    let result: Value = serde_json::from_str(&report(&tally).result_json()).unwrap();
    assert_eq!(result["event"], "result");
    assert_eq!(result["stop"], "end_turn");
    assert_eq!(result["cause"], Value::Null);
    assert_eq!(
        (&result["exit"], &result["code"]),
        (&Value::from("refused"), &Value::from(80))
    );
    assert_eq!(result["text"], "done");
    assert_eq!(
        (&result["turns"], &result["tool_calls"]),
        (&Value::from(1), &Value::from(1))
    );
    assert_eq!(result["refusals"]["total"], 1);
    assert_eq!(result["refusals"]["needs_approval"], 1);
    assert_eq!(result["refusals"]["denied_by_rule"], 0);
    assert_eq!(result["tokens"]["prompt"], 120);
    assert_eq!(result["tokens"]["cached"], 100);
    assert_eq!(result["tokens"]["completion"], 9);
    assert_eq!(result["cache"]["no_floor"], 1);
    assert_eq!(result["bounds"]["max_turns"], 24);
    assert_eq!(result["bounds"]["timeout_seconds"], 1);
    assert_eq!(result["bounds"]["repeat_limit"], 2);
    assert_eq!(result["bounds"]["slip_limit"], 2);
    assert_eq!(result["compaction"], Value::Null);
    assert_eq!(result["error"], Value::Null);
}

#[test]
fn a_result_is_one_line_and_its_keys_are_the_ones_the_help_table_lists() {
    let tally = tally_with_one_refusal();
    let line = report(&tally).result_json();
    assert!(!line.contains('\n'), "{line}");
    let object: serde_json::Map<String, Value> = serde_json::from_str(&line).unwrap();
    let mut written: Vec<&str> = object.keys().map(String::as_str).collect();
    let mut listed: Vec<&str> = RESULT.iter().map(|(key, _)| *key).collect();
    written.sort_unstable();
    listed.sort_unstable();
    assert_eq!(
        written, listed,
        "`tongs run --help` lists what the result holds"
    );
}

#[test]
fn a_timeout_and_a_signal_are_said_by_name_in_the_result_and_the_summary() {
    let tally = tally_with_one_refusal();
    let mut timed = report(&tally);
    timed.cause = Some(Cause::Timeout(SECONDS));
    timed.exit = Exit::TimedOut;
    let result: Value = serde_json::from_str(&timed.result_json()).unwrap();
    assert_eq!(
        (&result["cause"], &result["exit"]),
        (&Value::from("timeout"), &Value::from("timed_out"))
    );
    assert!(
        timed.summary().starts_with("stop end_turn (timeout 1 s)"),
        "{}",
        timed.summary()
    );

    let mut signalled = report(&tally);
    signalled.cause = Some(Cause::Signal(Exit::Terminated));
    signalled.exit = Exit::Terminated;
    let result: Value = serde_json::from_str(&signalled.result_json()).unwrap();
    assert_eq!(result["cause"], "signal");
    assert!(
        signalled
            .summary()
            .starts_with("stop end_turn (terminated)"),
        "{}",
        signalled.summary()
    );
}

#[test]
fn the_summary_line_counts_turns_calls_refusals_tokens_and_the_cache_verdicts() {
    let tally = tally_with_one_refusal();
    assert_eq!(
        report(&tally).summary(),
        "stop end_turn · turns 1 · tool calls 1 · refusals 1 (needs_approval 1) · tokens prompt 120, cached 100, completion 9 · cache no_floor 1 · session 07070707070707070707070707070707"
    );
}

#[test]
fn a_count_no_request_reported_is_a_dash_in_the_summary_and_null_in_the_result() {
    let tally = crate::headless::tally::Tally::default();
    let mut bare = report(&tally);
    bare.ended = Ended::NotStarted;
    bare.session = None;
    bare.exit = Exit::Ok;
    assert_eq!(
        bare.summary(),
        "stop not_started · turns 0 · tool calls 0 · refusals 0 · tokens prompt -, cached -, completion - · cache -"
    );
    let result: Value = serde_json::from_str(&bare.result_json()).unwrap();
    assert_eq!(result["tokens"]["prompt"], Value::Null);
    assert_eq!(result["session"], Value::Null);
}

#[test]
fn a_compaction_that_failed_is_in_the_result_and_not_in_the_exit() {
    let tally = tally_with_one_refusal();
    let mut failed = report(&tally);
    failed.compaction = Compaction::Failed("busy: …".to_owned());
    let result: Value = serde_json::from_str(&failed.result_json()).unwrap();
    assert_eq!(result["compaction"]["outcome"], "failed");
    assert_eq!(result["compaction"]["error"], "busy: …");
    assert_eq!(
        result["code"], 80,
        "the exit is the run's, not the compaction's"
    );
    let mut done = report(&tally);
    done.compaction = Compaction::Done;
    let result: Value = serde_json::from_str(&done.result_json()).unwrap();
    assert_eq!(result["compaction"]["outcome"], "done");
}
