use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Value, json};
use tongs_core::compaction::{Again, Kept};
use tongs_core::engine::{CallId, EngineId, ModelName, ServerError, ToolName};
use tongs_core::entry::{Ended, ErrorName, HeadName, NoteKind, ToolResult};
use tongs_core::events::{
    ApprovalAnswer, CallOutcome, Event, HookOutcome, Refusal, RetryCause, RunStart, TurnEnd, Wait,
};
use tongs_core::hooks::HookEvent;
use tongs_core::ids::EntryId;
use tongs_core::image::{BlobHash, ImageMedia, ImageRef};
use tongs_core::inbox::{Offset, Sender};
use tongs_core::journal::RepairedCall;
use tongs_core::mcp::{McpToolName, ServerName};
use tongs_core::memory::Scope;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::{Price, Stop};
use tongs_core::tools::{
    AllowAll, Allowance, ApprovalGate, ApprovalPolicy, ApprovalRequest, Effect, Judgment,
    MemoryAct, Millis, Plan, Said,
};
use tongs_core::units::{Bytes, Tokens, UnixMillis};
use tongs_core::workfolder::WorkFolder;

use super::print;
use crate::eventlog::{EVENTS, kind, line};
use crate::player::{Lines, Printer};
use crate::printed::Stdout;

const HAZARD: &str = "a\u{9b}2J\u{7f}\u{202e}\u{2067}b\u{1b}[2J\u{7}\rc\td\ne";

const BIDI: &str = "l\u{202e}ea\u{2067}d";

type Place = (&'static str, String);

type Case = (&'static str, Event, Vec<Place>);

fn places(list: &[(&'static str, &'static str)]) -> Vec<Place> {
    list.iter()
        .map(|(place, text)| (*place, (*text).to_owned()))
        .collect()
}

fn call() -> CallId {
    CallId::new(HAZARD)
}

fn tool() -> ToolName {
    ToolName::new(HAZARD)
}

fn entry(byte: u8) -> EntryId {
    EntryId::from_bytes([byte; 16])
}

fn work_path(name: &str) -> tongs_core::workfolder::WorkPath {
    WorkFolder::new([std::env::temp_dir()])
        .expect("the temporary directory is a folder")
        .resolve(name)
        .expect("a plain name resolves under the granted folder")
}

fn request() -> Arc<ApprovalRequest> {
    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default());
    let plan = Plan::new(
        tongs_core::tools::ToolName::new("write").expect("write is a tool's name"),
        &json!({"path": HAZARD}).to_string(),
        vec![Effect::Write(work_path(&format!("{BIDI}.txt")))],
    );
    let Judgment::Ask(request) = gate.judge(&plan) else {
        panic!("a write asks under the default policy");
    };
    Arc::new(request)
}

fn usage() -> Usage {
    Usage {
        reused: Reused::Reported {
            prompt: Tokens::new(80),
            cached: Tokens::new(75),
        },
        completion: Some(Tokens::new(9)),
    }
}

fn run_cases() -> Vec<Case> {
    let waiting = vec![("/wait/why", format!("http_503: {HAZARD} — try again"))];
    vec![
        (
            "run_started",
            Event::RunStarted {
                how: RunStart::Prompt,
                engine: EngineId {
                    backend: HAZARD.to_owned(),
                    served_model: ModelName::new(HAZARD),
                    fingerprint: HAZARD.to_owned(),
                },
            },
            places(&[
                ("/engine/backend", HAZARD),
                ("/engine/served_model", HAZARD),
                ("/engine/fingerprint", HAZARD),
            ]),
        ),
        (
            "noted",
            Event::Noted {
                entry: entry(2),
                note: NoteKind::Memory,
                text: Arc::from(HAZARD),
            },
            places(&[("/text", HAZARD)]),
        ),
        (
            "checked",
            Event::Checked {
                entry: Some(entry(2)),
                check: Arc::new(tongs_core::run::StopCheck::Failing {
                    lines: vec![HAZARD.to_owned()],
                }),
            },
            places(&[("/check/lines/0", HAZARD)]),
        ),
        ("turn_started", Event::TurnStarted { turn: 1 }, places(&[])),
        (
            "waiting",
            Event::Waiting {
                wait: Wait::Retry {
                    attempt: 1,
                    of: 5,
                    after: Millis::new(250),
                    cause: RetryCause::Status(503),
                    why: Refusal::of(&format!("http_503: {HAZARD} — try again")),
                },
                since: UnixMillis::new(1_000),
            },
            waiting,
        ),
        (
            "first_token",
            Event::FirstToken {
                waited: Millis::new(40),
            },
            places(&[]),
        ),
        (
            "text_delta",
            Event::TextDelta {
                text: Arc::from(HAZARD),
            },
            places(&[("/text", HAZARD)]),
        ),
        (
            "thought_delta",
            Event::ThoughtDelta {
                text: Arc::from(HAZARD),
            },
            places(&[("/text", HAZARD)]),
        ),
        (
            "turn_ended",
            turn_ended_case(
                TurnEnd::Answered {
                    finish: Some(HAZARD.to_owned()),
                },
                Some(ModelName::new(HAZARD)),
            ),
            places(&[("/end", HAZARD), ("/model", HAZARD)]),
        ),
        (
            "turn_ended on a stream error",
            turn_ended_case(
                TurnEnd::Partial {
                    ended: Ended::StreamError {
                        error: ServerError {
                            kind: Some(HAZARD.to_owned()),
                            code: None,
                            message: HAZARD.to_owned(),
                        },
                    },
                },
                None,
            ),
            vec![("/end", format!("error:{HAZARD}"))],
        ),
        (
            "run_ended",
            Event::RunEnded {
                stop: Stop::EndTurn,
                turns: 1,
            },
            places(&[]),
        ),
    ]
}

fn turn_ended_case(end: TurnEnd, model: Option<ModelName>) -> Event {
    Event::TurnEnded {
        turn: 1,
        speed: None,
        entry: entry(1),
        end,
        usage: usage(),
        reread: Some(Tokens::new(5)),
        verdict: Verdict::NoFloor,
        cache_break: None,
        model,
    }
}

fn thought_cases() -> Vec<Case> {
    vec![(
        "budget_lifted",
        Event::BudgetLifted {
            turn: 2,
            cap: Tokens::new(4_096),
            thought: Tokens::new(4_124),
        },
        places(&[]),
    )]
}

fn call_cases() -> Vec<Case> {
    let server = ServerName::new("notes").expect("notes is a server's name");
    vec![
        (
            "call_start",
            Event::CallStart {
                index: 0,
                id: call(),
                name: tool(),
            },
            places(&[("/id", HAZARD), ("/name", HAZARD)]),
        ),
        (
            "call_args",
            Event::CallArgs {
                index: 0,
                piece: Arc::from(HAZARD),
            },
            places(&[("/piece", HAZARD)]),
        ),
        (
            "slip",
            Event::Slip {
                call: call(),
                tool: tool(),
                error: ErrorName::new("unknown_tool").expect("a name the journal gives"),
            },
            places(&[("/call", HAZARD), ("/tool", HAZARD)]),
        ),
        (
            "posted",
            Event::Posted {
                call: call(),
                turn: 3,
                text: Arc::from(HAZARD),
            },
            places(&[("/call", HAZARD), ("/text", HAZARD)]),
        ),
        (
            "call_planned",
            Event::CallPlanned {
                call: call(),
                tool: tool(),
                effects: vec![
                    Effect::Read(work_path(&format!("{BIDI}.txt"))),
                    Effect::Write(work_path(&format!("{BIDI}.new"))),
                    Effect::Network {
                        host: HAZARD.to_owned(),
                    },
                    Effect::Process {
                        command: HAZARD.to_owned(),
                        cwd: work_path("."),
                        runs: tongs_core::tools::Runs::Foreground,
                    },
                    Effect::Host {
                        class: HAZARD.to_owned(),
                    },
                    Effect::Mcp {
                        server: server.clone(),
                        tool: McpToolName::new(&server, "lookup").expect("a plain tool name"),
                    },
                    Effect::Memory {
                        act: MemoryAct::Save,
                        scope: Scope::Folder,
                        file: HAZARD.to_owned(),
                        text: HAZARD.to_owned(),
                    },
                ],
            },
            places(&[
                ("/call", HAZARD),
                ("/tool", HAZARD),
                ("/effects/2/host", HAZARD),
                ("/effects/3/command", HAZARD),
                ("/effects/4/class", HAZARD),
                ("/effects/6/file", HAZARD),
                ("/effects/6/text", HAZARD),
            ])
            .into_iter()
            .chain([
                ("/effects/0/path", format!("{BIDI}.txt")),
                ("/effects/1/path", format!("{BIDI}.new")),
            ])
            .collect(),
        ),
        (
            "repeat_blocked",
            Event::RepeatBlocked {
                call: call(),
                tool: tool(),
            },
            places(&[("/call", HAZARD), ("/tool", HAZARD)]),
        ),
    ]
}

fn approval_cases() -> Vec<Case> {
    let failed = places(&[("/call", HAZARD), ("/outcome/error", "tool_failed")])
        .into_iter()
        .chain([(
            "/outcome/refusal",
            format!("tool_failed: {HAZARD} — try another way"),
        )])
        .collect();
    vec![
        (
            "approval_requested",
            Event::ApprovalRequested {
                call: call(),
                request: request(),
            },
            vec![
                ("/call", HAZARD.to_owned()),
                ("/arguments", json!({"path": HAZARD}).to_string()),
                ("/effects/0/path", format!("{BIDI}.txt")),
            ],
        ),
        (
            "approval_decided",
            Event::ApprovalDecided {
                call: call(),
                answer: ApprovalAnswer::Rejected {
                    why: HAZARD.to_owned(),
                },
            },
            places(&[("/call", HAZARD), ("/answer/why", HAZARD)]),
        ),
        (
            "call_started",
            Event::CallStarted {
                call: call(),
                tool: tool(),
                allowance: Allowance::ByRule(HAZARD.to_owned()),
            },
            places(&[
                ("/call", HAZARD),
                ("/tool", HAZARD),
                ("/allowance/rule", HAZARD),
            ]),
        ),
        (
            "call_started on an always",
            Event::CallStarted {
                call: call(),
                tool: tool(),
                allowance: Allowance::Always(request().always_key().clone()),
            },
            places(&[("/call", HAZARD), ("/allowance/kind", "always")]),
        ),
        (
            "call_finished",
            Event::CallFinished {
                call: call(),
                tool: tool(),
                entry: entry(3),
                outcome: CallOutcome::Output {
                    exit: Some(0),
                    bytes: Bytes::new(3),
                    preview: Arc::from(HAZARD),
                    took: Millis::new(1),
                    images: vec![ImageRef {
                        sha256: BlobHash::of(b"png"),
                        media: ImageMedia::Png,
                        bytes: Bytes::new(3),
                        width: 1,
                        height: 1,
                    }],
                    said: Said::Nothing,
                },
                change: None,
                todo: None,
            },
            places(&[
                ("/call", HAZARD),
                ("/tool", HAZARD),
                ("/outcome/preview", HAZARD),
            ]),
        ),
        (
            "call_finished on a failure",
            Event::CallFinished {
                call: call(),
                tool: tool(),
                entry: entry(3),
                outcome: CallOutcome::Failed {
                    error: ErrorName::new("tool_failed").expect("a name the journal gives"),
                    refusal: Refusal::of(&format!("tool_failed: {HAZARD} — try another way")),
                    took: None,
                },
                change: None,
                todo: None,
            },
            failed,
        ),
        (
            "call_finished on a rejection",
            Event::CallFinished {
                call: call(),
                tool: tool(),
                entry: entry(3),
                outcome: CallOutcome::Rejected {
                    why: HAZARD.to_owned(),
                    remembered: false,
                },
                change: None,
                todo: None,
            },
            places(&[("/call", HAZARD), ("/outcome/why", HAZARD)]),
        ),
    ]
}

fn session_cases() -> Vec<Case> {
    let failed = vec![("/refusal", format!("http: {HAZARD} — try again"))];
    let repaired = places(&[
        ("/calls/0/call", HAZARD),
        ("/calls/0/result/output/text", HAZARD),
    ]);
    vec![
        (
            "received",
            Event::Received {
                entry: entry(3),
                from: Sender::new(BIDI).expect("a name with no control character"),
                offset: Offset::new(40),
                text: Arc::from(HAZARD),
            },
            places(&[("/from", BIDI), ("/text", HAZARD)]),
        ),
        (
            "inbox_refused",
            Event::InboxRefused {
                offset: Offset::new(57),
                bytes: 17,
                refusal: Refusal::of(&format!(
                    "inbox_line_not_a_message: {HAZARD} — write each line as one JSON object"
                )),
            },
            vec![(
                "/refusal",
                format!("inbox_line_not_a_message: {HAZARD} — write each line as one JSON object"),
            )],
        ),
        (
            "journal_repaired",
            Event::JournalRepaired {
                cut: Bytes::new(12),
                calls: vec![RepairedCall {
                    call: call(),
                    result: ToolResult::Output {
                        text: HAZARD.to_owned(),
                        exit: None,
                        images: Vec::new(),
                        check: None,
                    },
                }],
                blobs_removed: 2,
            },
            repaired,
        ),
        (
            "images_let_go",
            Event::ImagesLetGo {
                count: 11,
                carried: 10,
            },
            Vec::new(),
        ),
        (
            "compaction_stopped",
            Event::CompactionStopped {
                refusal: Refusal::of(&format!("summary_failed: {HAZARD} — the run goes on")),
            },
            vec![(
                "/refusal",
                format!("summary_failed: {HAZARD} — the run goes on"),
            )],
        ),
        (
            "run_failed",
            Event::RunFailed {
                refusal: Refusal::of(&format!("http: {HAZARD} — try again")),
            },
            failed,
        ),
        (
            "summary_again",
            Event::SummaryAgain {
                why: Again::Called,
                usage: usage(),
            },
            places(&[]),
        ),
        (
            "compacted",
            Event::Compacted {
                entry: entry(7),
                summarized: 9,
                kept: Kept::Unfinished,
                usage: usage(),
            },
            places(&[]),
        ),
        (
            "branched",
            Event::Branched {
                head: HeadName::new("try-1").expect("a head's name"),
                at: entry(5),
                entry: entry(6),
                price: Price::NotReported,
            },
            places(&[]),
        ),
        (
            "head_switched",
            Event::HeadSwitched {
                from: HeadName::new("main").expect("a head's name"),
                head: HeadName::new("try-1").expect("a head's name"),
                to: entry(5),
                entry: entry(7),
                price: Price::NotReported,
            },
            places(&[]),
        ),
        ("lagged", Event::Lagged { dropped: 3 }, places(&[])),
    ]
}

fn hook_cases() -> Vec<Case> {
    vec![(
        "hooked",
        Event::Hooked {
            event: HookEvent::PreTool,
            hook: HAZARD.to_owned(),
            origin: tongs_core::hooks::HookOrigin::User,
            tool: Some(tool()),
            entry: None,
            outcome: HookOutcome::Failed {
                error: tongs_core::hooks::HookFailureKind::Exit,
                detail: HAZARD.to_owned(),
            },
        },
        places(&[
            ("/hook", HAZARD),
            ("/tool", HAZARD),
            ("/outcome/detail", HAZARD),
        ]),
    )]
}

#[test]
fn every_kind_s_line_on_standard_error_is_written_out_and_reads_back_as_the_event() {
    let all: Vec<Case> = run_cases()
        .into_iter()
        .chain(hook_cases())
        .chain(thought_cases())
        .chain(call_cases())
        .chain(approval_cases())
        .chain(session_cases())
        .collect();
    let table: BTreeSet<&str> = EVENTS
        .iter()
        .map(|(kind, _)| *kind)
        .filter(|kind| *kind != "session")
        .collect();
    let held: BTreeSet<&str> = all.iter().map(|(_, event, _)| kind(event)).collect();
    assert_eq!(
        held, table,
        "every kind the table names is held here, and no other"
    );
    let mut wrong = Vec::new();
    for (what, event, places) in all {
        let (result, out, err) = print(false, true, std::slice::from_ref(&event));
        let Some(line) = err.lines().next() else {
            wrong.push(format!("{what}: no line was written ({result:?})"));
            continue;
        };
        let value: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        if value.is_null() {
            wrong.push(format!("{what}: the line is not JSON: {line:?}"));
            continue;
        }
        if value["event"] != kind(&event) {
            wrong.push(format!("{what}: the line names another kind: {line:?}"));
        }
        for (place, text) in places {
            if value.pointer(place) != Some(&json!(text)) {
                wrong.push(format!(
                    "{what}: {place} does not read back as the text that went in: {line:?}"
                ));
            }
        }
        if line.chars().any(tongs_tui::is_terminal_hazard) {
            wrong.push(format!(
                "{what}: a character a terminal acts on is on the line as itself: {line:?}"
            ));
        }
        if kind(&event) != "turn_ended" && !out.is_empty() {
            wrong.push(format!("{what}: the log wrote to standard output: {out:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "the lines the writer wrote on standard error:\n{}",
        wrong.join("\n")
    );
}

#[test]
fn the_line_of_an_event_with_nothing_to_write_out_is_the_one_eventlog_made() {
    let event = super::turn_ended();
    let (_, _, err) = print(false, true, std::slice::from_ref(&event));
    assert_eq!(
        err,
        format!("{}\n", line(&event)),
        "nothing is copied or changed"
    );
}

#[test]
fn the_session_line_is_written_out_like_the_rest_of_the_log() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut printer = Printer::new(
        &mut out,
        &mut err,
        false,
        true,
        Lines::Stderr,
        Stdout::Elsewhere,
    );
    let journal = json!({
        "event": "session",
        "journal": HAZARD,
        "session": "0123456789abcdef0123456789abcdef",
    })
    .to_string();
    printer.log(&journal).expect("a vector takes the line");
    let err = String::from_utf8(err).expect("the log is UTF-8");
    let line = err.strip_suffix('\n').unwrap_or(&err);
    assert!(
        !line.contains('\n') && out.is_empty(),
        "one line on standard error and nothing on standard output: {err:?}"
    );
    let value: Value = serde_json::from_str(line).expect("still JSON");
    assert_eq!(
        value.pointer("/journal"),
        Some(&json!(HAZARD)),
        "the path reads back as it was"
    );
    assert!(
        !line.chars().any(tongs_tui::is_terminal_hazard),
        "no character a terminal acts on is on the line as itself: {line:?}"
    );
}
