use std::num::NonZeroU64;

use serde_json::{Value, json};
use tongs_core::engine::{CallId, ToolName};
use tongs_core::events::{CallOutcome, Event, Refusal, RetryCause, TurnEnd, Wait};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::Stop;
use tongs_core::tools::{Engine, Probe, Sandbox, SandboxChoice, SandboxState, Unavailable};
use tongs_core::units::{Millis, Tokens};
use tongs_tui::Show;

use super::{Bounds, Cause, Compaction, Ended, RESULT, Report, Sandboxing, exit_of};
use crate::exit::Exit;
use crate::player::Incomplete;

const SECONDS: NonZeroU64 = NonZeroU64::MIN;

const WHOLE: Result<(), Incomplete> = Ok(());

const CUT: Result<(), Incomplete> = Err(Incomplete::Stopped(Stop::TurnLimit));

#[test]
fn the_exit_is_read_off_one_table_in_the_order_of_what_outranks_what() {
    let signal = Some(Cause::Signal(Exit::Terminated));
    let timeout = Some(Cause::Timeout(SECONDS));
    let table = [
        (signal, WHOLE, 0, Exit::Terminated),
        (signal, CUT, 3, Exit::Terminated),
        (timeout, WHOLE, 2, Exit::TimedOut),
        (timeout, CUT, 0, Exit::TimedOut),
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
        speed: None,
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
        cache_break: None,
        model: None,
    });
    tally.see(&Event::CallFinished {
        call: CallId::new("c"),
        tool: ToolName::new("write"),
        entry: EntryId::from_bytes([2; 16]),
        outcome: CallOutcome::Rejected {
            why: "needs_approval: write a.txt asks".to_owned(),
            remembered: false,
        },
        change: None,
        todo: None,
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
        sandbox: &Sandboxing::Enforced,
        tally,
        jobs: tongs_core::tools::JobsLeft::default(),
        released: None,
        show: Show::default(),
        validated_json: None,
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

fn retried(tally: &mut crate::headless::tally::Tally, attempt: u32, after_ms: u64) {
    tally.see(&Event::Waiting {
        wait: Wait::Retry {
            attempt,
            of: 5,
            after: Millis::new(after_ms),
            cause: RetryCause::Status(429),
            why: Refusal::of(&"http: the server answered 429 — wait"),
        },
        since: tongs_core::units::UnixMillis::new(0),
    });
}

#[test]
fn retries_and_what_they_waited_are_in_the_result_and_in_the_summary_only_when_there_were_any() {
    let mut tally = tally_with_one_refusal();
    let none: Value = serde_json::from_str(&report(&tally).result_json()).unwrap();
    assert_eq!(
        (&none["retries"], &none["retry_wait_ms"]),
        (&Value::from(0), &Value::from(0)),
        "the keys are always there"
    );
    assert!(
        !report(&tally).summary().contains("retries"),
        "and the summary says nothing of a run that did not retry: {}",
        report(&tally).summary()
    );
    retried(&mut tally, 1, 1_000);
    retried(&mut tally, 2, 2_000);
    let some: Value = serde_json::from_str(&report(&tally).result_json()).unwrap();
    assert_eq!(
        (&some["retries"], &some["retry_wait_ms"]),
        (&Value::from(2), &Value::from(3_000))
    );
    assert!(
        report(&tally)
            .summary()
            .contains(" · retries 2 (waited 3 s) · "),
        "{}",
        report(&tally).summary()
    );
    retried(&mut tally, 3, 500);
    assert!(
        report(&tally)
            .summary()
            .contains(" · retries 3 (waited 3.5 s) · "),
        "a tenth of a second is shown, and no finer: {}",
        report(&tally).summary()
    );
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
fn the_summary_says_what_the_server_released_and_nothing_when_it_held_nothing() {
    let tally = tally_with_one_refusal();
    let mut released = report(&tally);
    released.released = Some(tongs_core::engine::Released {
        states: 2,
        slots: 1,
        host_bytes: 4096,
        slot_positions: 64,
        gave_back: None,
        pending: 0,
    });
    assert!(
        released
            .summary()
            .ends_with(" · cache no_floor 1 · released 2 states (4 KiB), 1 slot · session 07070707070707070707070707070707"),
        "{}",
        released.summary()
    );
    released.released = Some(tongs_core::engine::Released::default());
    assert!(
        !released.summary().contains("released"),
        "{}",
        released.summary()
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

fn settled(choice: SandboxChoice, probe: &Probe) -> SandboxState {
    SandboxState::resolve(choice, probe, None, &[])
}

#[test]
fn the_run_reads_what_holds_its_commands_off_the_one_state_the_chat_settles_and_a_refusal_ends_it()
{
    let works = Probe::ready(Engine::Landlock { abi: 8 });
    let cannot = Probe::unavailable(Unavailable::KernelTooOld { abi: 2 });
    let table = [
        (
            "nothing asked, the machine enforces",
            settled(SandboxChoice::Default, &works),
            Ok(Sandboxing::Enforced),
        ),
        (
            "work-folder by name, the machine enforces",
            settled(SandboxChoice::Named(Sandbox::WorkFolder), &works),
            Ok(Sandboxing::Enforced),
        ),
        (
            "off, on any machine",
            settled(SandboxChoice::Named(Sandbox::Off), &cannot),
            Ok(Sandboxing::Off),
        ),
        (
            "nothing asked, the machine cannot: the run goes on and names why",
            settled(SandboxChoice::Default, &cannot),
            Ok(Sandboxing::NoSandbox {
                reason: "sandbox_kernel_too_old",
            }),
        ),
        (
            "work-folder by name, the machine cannot: no command may run, so the run does not start",
            settled(SandboxChoice::Named(Sandbox::WorkFolder), &cannot),
            Err(Unavailable::KernelTooOld { abi: 2 }),
        ),
    ];
    for (what, state, want) in table {
        assert_eq!(Sandboxing::of(false, &state), want, "{what}");
    }
}

#[test]
fn a_run_with_no_tools_asks_nothing_of_the_machine_and_its_result_says_no_sandbox_was_in_question()
{
    let cannot = Probe::unavailable(Unavailable::NoLandlock);
    let by_name = settled(SandboxChoice::Named(Sandbox::WorkFolder), &cannot);
    assert_eq!(Sandboxing::of(true, &by_name), Ok(Sandboxing::NoTools));
    let tally = tally_with_one_refusal();
    let result: Value = serde_json::from_str(
        &Report {
            sandbox: &Sandboxing::NoTools,
            ..report(&tally)
        }
        .result_json(),
    )
    .unwrap();
    assert_eq!(result["sandbox"], Value::Null);
}

#[test]
fn the_result_says_the_state_and_for_a_run_that_went_on_unconfined_the_name_of_why() {
    let tally = tally_with_one_refusal();
    let said = |sandbox: &Sandboxing| -> Value {
        let line = Report {
            sandbox,
            ..report(&tally)
        }
        .result_json();
        serde_json::from_str::<Value>(&line).unwrap()["sandbox"].clone()
    };
    assert_eq!(
        said(&Sandboxing::Enforced),
        json!({"state": "enforced", "reason": null})
    );
    assert_eq!(
        said(&Sandboxing::Off),
        json!({"state": "off", "reason": null})
    );
    assert_eq!(
        said(&Sandboxing::NoSandbox {
            reason: "sandbox_unavailable"
        }),
        json!({"state": "no_sandbox", "reason": "sandbox_unavailable"})
    );
}

fn tally_with_a_measured_request() -> crate::headless::tally::Tally {
    let speed: tongs_core::speed::Speed = serde_json::from_str(
        r#"{"first_token":412,"decode":{"clock":{"tokens":400,"milli_per_second":142300}},"prompt":{"tokens":900,"milli_per_second":2113000},"wall":4000}"#,
    )
    .unwrap();
    let mut tally = crate::headless::tally::Tally::default();
    tally.see(&Event::TurnStarted { turn: 1 });
    tally.see(&Event::TurnEnded {
        turn: 1,
        speed: Some(speed),
        entry: EntryId::from_bytes([1; 16]),
        end: TurnEnd::Answered { finish: None },
        usage: Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(1_000),
                cached: Tokens::new(100),
            },
            completion: Some(Tokens::new(400)),
        },
        reread: None,
        verdict: Verdict::NoFloor,
        cache_break: None,
        model: None,
    });
    tally
}

#[test]
fn the_summary_leaves_out_the_speed_parts_show_leaves_out_and_the_result_carries_them_all() {
    use tongs_tui::{ShowKey, SpeedParts};
    let tally = tally_with_a_measured_request();
    let with = |speed: SpeedParts| {
        let mut show = Show::default().set(ShowKey::Meter, "false").unwrap();
        show.speed = speed;
        Report {
            show,
            ..report(&tally)
        }
    };
    let all = with(SpeedParts::ALL);
    let summary = all.summary();
    assert!(
        summary.contains("tok/s") && summary.contains("pp ") && summary.contains("first token"),
        "the default says every part: {summary}"
    );
    let off = with(SpeedParts::NONE);
    let said = off.summary();
    assert_eq!(
        said,
        summary
            .split(" · ")
            .filter(|part| !part.contains("tok/s")
                && !part.starts_with("pp ")
                && !part.starts_with("first token"))
            .collect::<Vec<_>>()
            .join(" · "),
        "`speed` off removes exactly the speed parts and no other part of the line: {said}"
    );
    let named = with(SpeedParts::of(&[tongs_tui::Part::FirstToken]));
    let line = named.summary();
    assert!(
        line.contains("first token") && !line.contains("tok/s") && !line.contains("pp "),
        "a list keeps the parts it names: {line}"
    );
    assert_eq!(
        all.result_json(),
        off.result_json(),
        "the result a script reads carries every figure whatever the summary shows"
    );
    let result: Value = serde_json::from_str(&off.result_json()).unwrap();
    assert!(
        result["speed"]["decode_tps"].is_number()
            && result["speed"]["first_token_ms"] == json!(412),
        "{result}"
    );
}
