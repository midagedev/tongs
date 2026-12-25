use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json as literal};
use tongs_core::compaction::{Again, Kept};
use tongs_core::engine::{CallId, EngineId, ModelName, ToolName};
use tongs_core::entry::{Capability, Ended, ErrorName, HeadName, NoteKind, ToolResult};
use tongs_core::events::{
    ApprovalAnswer, CallOutcome, Event, HookOutcome, Refusal, RetryCause, RunStart, TurnEnd, Wait,
};
use tongs_core::hooks::HookEvent;
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::image::{BlobHash, ImageMedia, ImageRef, Unavailability};
use tongs_core::inbox::{Offset, Sender};
use tongs_core::journal::RepairedCall;
use tongs_core::outcome::{
    CacheBreak, FieldDiff, ItemRole, LocalWhy, PrefixDiff, Reused, ServerCause, Usage, Verdict,
};
use tongs_core::run::{Price, Stop, StopCheck};
use tongs_core::tools::{
    AllowAll, Allowance, ApprovalGate, ApprovalMode, ApprovalPolicy, ApprovalRequest, Effect,
    Judgment, Millis, Plan, Said,
};
use tongs_core::units::{Bytes, Tokens, UnixMillis};
use tongs_core::workfolder::{WorkFolder, WorkPath};

use super::{EVENTS, json, kind, line, session_line};

fn work_path(name: &str) -> WorkPath {
    WorkFolder::new([std::env::temp_dir()])
        .unwrap()
        .resolve(name)
        .unwrap()
}

fn request() -> Arc<ApprovalRequest> {
    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default());
    let plan = Plan::new(
        tongs_core::tools::ToolName::new("write").unwrap(),
        "{\"path\":\"a.txt\"}",
        vec![Effect::Write(work_path("a.txt"))],
    );
    let Judgment::Ask(request) = gate.judge(&plan) else {
        panic!("a write asks under the default policy");
    };
    Arc::new(request)
}

fn branched(price: Price) -> Event {
    Event::Branched {
        head: HeadName::new("try-1").unwrap(),
        at: EntryId::from_bytes([5; 16]),
        entry: EntryId::from_bytes([6; 16]),
        price,
    }
}

fn switched(price: Price) -> Event {
    Event::HeadSwitched {
        from: HeadName::new("main").unwrap(),
        head: HeadName::new("try-1").unwrap(),
        to: EntryId::from_bytes([5; 16]),
        entry: EntryId::from_bytes([7; 16]),
        price,
    }
}

fn turn_ended() -> Event {
    Event::TurnEnded {
        turn: 1,
        speed: None,
        entry: EntryId::from_bytes([1; 16]),
        end: TurnEnd::Answered {
            finish: Some("stop".to_owned()),
        },
        usage: Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(80),
                cached: Tokens::new(75),
            },
            completion: Some(Tokens::new(9)),
        },
        reread: Some(Tokens::new(5)),
        verdict: Verdict::Met {
            floor: Tokens::new(70),
            cached: Tokens::new(75),
        },
        cache_break: None,
        model: None,
    }
}

fn received() -> Event {
    Event::Received {
        entry: EntryId::from_bytes([3; 16]),
        from: Sender::new("lead").unwrap(),
        offset: Offset::new(40),
        text: Arc::from("stop after the tests"),
    }
}

fn refused() -> Event {
    Event::InboxRefused {
        offset: Offset::new(57),
        bytes: 17,
        refusal: Refusal::of(
            &"inbox_line_not_a_message: expected value — write each line as one JSON object",
        ),
    }
}

fn posted(turn: u32) -> Event {
    Event::Posted {
        call: CallId::new("c2"),
        turn,
        text: Arc::from("tests are red; stopping"),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one event of each variant, in the table's order: it grows with the enum (2026-12-13: `compaction_stopped`)"
)]
fn one_of_each() -> Vec<Event> {
    let engine = EngineId {
        backend: "llama.cpp".to_owned(),
        served_model: ModelName::new("m"),
        fingerprint: "ab".repeat(32),
    };
    let reused = Reused::Reported {
        prompt: Tokens::new(80),
        cached: Tokens::new(75),
    };
    vec![
        Event::RunStarted {
            how: RunStart::Prompt,
            engine,
        },
        Event::Noted {
            entry: EntryId::from_bytes([2; 16]),
            note: NoteKind::Unattended,
            text: Arc::from("Context from tongs, not from the user: x"),
        },
        Event::Checked {
            entry: Some(EntryId::from_bytes([3; 16])),
            check: Arc::new(StopCheck::Returned {
                nth: 1,
                lines: vec!["world.html opened in Chrome 160 headless: 1 error".to_owned()],
            }),
        },
        Event::Hooked {
            event: HookEvent::PreTool,
            hook: "guard".to_owned(),
            origin: tongs_core::hooks::HookOrigin::User,
            tool: Some(ToolName::new("shell")),
            entry: None,
            outcome: HookOutcome::Denied {
                head: "force push forbidden".to_owned(),
            },
        },
        received(),
        refused(),
        Event::TurnStarted { turn: 1 },
        Event::BudgetLifted {
            turn: 2,
            cap: Tokens::new(4_096),
            thought: Tokens::new(4_124),
        },
        Event::Waiting {
            wait: Wait::RequestSent {
                reread_estimate: Some(Tokens::new(5)),
                first_token_limit: Some(Millis::new(900)),
            },
            since: UnixMillis::new(1_000),
        },
        Event::FirstToken {
            waited: Millis::new(40),
        },
        Event::TextDelta {
            text: Arc::from("hi \"there\"\n"),
        },
        Event::ThoughtDelta {
            text: Arc::from("hmm"),
        },
        Event::CallStart {
            index: 0,
            id: CallId::new("c1"),
            name: ToolName::new("read"),
        },
        Event::CallArgs {
            index: 0,
            piece: Arc::from("{\"p\""),
        },
        turn_ended(),
        Event::Slip {
            call: CallId::new("c1"),
            tool: ToolName::new("read"),
            error: ErrorName::new("unknown_tool").unwrap(),
        },
        posted(1),
        Event::CallPlanned {
            call: CallId::new("c1"),
            tool: ToolName::new("write"),
            effects: vec![Effect::Write(work_path("a.txt"))],
        },
        Event::ApprovalRequested {
            call: CallId::new("c1"),
            request: request(),
        },
        Event::ApprovalDecided {
            call: CallId::new("c1"),
            answer: ApprovalAnswer::Allowed(Allowance::Once),
        },
        Event::CallStarted {
            call: CallId::new("c1"),
            tool: ToolName::new("write"),
            allowance: Allowance::Once,
        },
        Event::CallFinished {
            call: CallId::new("c1"),
            tool: ToolName::new("write"),
            entry: EntryId::from_bytes([3; 16]),
            outcome: CallOutcome::NotRun,
            change: None,
            todo: None,
        },
        Event::RepeatBlocked {
            call: CallId::new("c1"),
            tool: ToolName::new("write"),
        },
        Event::SummaryAgain {
            why: Again::Called,
            usage: Usage {
                reused,
                completion: Some(Tokens::new(60)),
            },
        },
        Event::Compacted {
            entry: EntryId::from_bytes([7; 16]),
            summarized: 9,
            kept: Kept::Unfinished,
            usage: Usage {
                reused,
                completion: Some(Tokens::new(12)),
            },
        },
        Event::CompactionStopped {
            refusal: Refusal::of(&"summary_cut: the summary was cut — the run goes on"),
        },
        Event::ImagesLetGo {
            count: 11,
            carried: 10,
        },
        Event::RunEnded {
            stop: Stop::EndTurn,
            turns: 1,
        },
        Event::RunFailed {
            refusal: Refusal::of(&"busy: another run is open — wait for it"),
        },
        Event::JournalRepaired {
            blobs_removed: 2,
            cut: Bytes::new(12),
            calls: vec![RepairedCall {
                call: CallId::new("c1"),
                result: ToolResult::NotRun,
            }],
        },
        branched(Price::NotReported),
        switched(Price::NoFloor {
            prompt: Tokens::new(40),
            time: None,
        }),
        Event::Lagged { dropped: 3 },
    ]
}

#[test]
fn every_event_has_a_kind_in_the_table_and_the_table_has_no_other() {
    let events = one_of_each();
    let kinds: Vec<&str> = events.iter().map(kind).collect();
    let table: Vec<&str> = EVENTS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| *name != "session")
        .collect();
    assert_eq!(
        kinds, table,
        "one event of each variant, in the table's order"
    );
    let distinct: BTreeSet<&str> = kinds.iter().copied().collect();
    assert_eq!(distinct.len(), kinds.len(), "no two variants share a kind");
    assert_eq!(
        EVENTS.len(),
        kinds.len() + 1,
        "the table has the core's kinds and the command's session line"
    );
}

#[test]
fn a_note_line_names_its_kind_and_entry_and_holds_no_more_than_the_text() {
    let event = Event::Noted {
        entry: EntryId::from_bytes([2; 16]),
        note: NoteKind::Limit,
        text: Arc::from(
            "Context from tongs, not from the user: this run has reached its limit of 2 turns.",
        ),
    };
    assert_eq!(
        json(&event),
        literal!({
            "event": "noted",
            "entry": EntryId::from_bytes([2; 16]).to_string(),
            "note": "limit",
            "text": "Context from tongs, not from the user: this run has reached its limit of 2 turns.",
        }),
        "exactly the keys the table names: the entry, the kind, the text as sent"
    );
}

#[test]
fn a_message_a_refused_line_and_a_told_line_name_their_fields_and_no_more() {
    assert_eq!(
        json(&received()),
        literal!({
            "event": "received",
            "entry": EntryId::from_bytes([3; 16]).to_string(),
            "from": "lead",
            "offset": 40,
            "text": "stop after the tests",
        }),
        "the sender's own text, not the note the model reads"
    );
    assert_eq!(
        json(&refused()),
        literal!({
            "event": "inbox_refused",
            "offset": 57,
            "bytes": 17,
            "refusal": "inbox_line_not_a_message: expected value — write each line as one JSON object",
            "name": "inbox_line_not_a_message",
        }),
        "the refusal's text and name, and where its line ends"
    );
    assert_eq!(
        json(&posted(3)),
        literal!({
            "event": "posted",
            "call": "c2",
            "turn": 3,
            "text": "tests are red; stopping",
        }),
        "the call, the turn and the text the line holds"
    );
}

#[test]
fn every_line_is_one_json_object_whose_event_is_its_kind() {
    for event in one_of_each() {
        let text = line(&event);
        assert!(!text.contains('\n'), "{text}: one line");
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        assert_eq!(
            parsed.get("event").and_then(Value::as_str),
            Some(kind(&event)),
            "{text}"
        );
    }
}

#[test]
fn keys_are_sorted_so_a_line_is_the_same_bytes_each_time() {
    for event in one_of_each() {
        let value = json(&event);
        let Value::Object(map) = &value else {
            panic!("{event:?}: an object");
        };
        let keys: Vec<&String> = map.keys().collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted, "{}", kind(&event));
        assert_eq!(line(&event), line(&event), "same bytes twice");
    }
}

#[test]
fn the_documented_fields_are_the_fields_a_line_has() {
    let expect: [(&str, &[&str]); 33] = [
        ("run_started", &["engine", "event", "how"]),
        ("noted", &["entry", "event", "note", "text"]),
        ("checked", &["check", "entry", "event"]),
        ("turn_started", &["event", "turn"]),
        ("budget_lifted", &["cap", "event", "thought", "turn"]),
        ("waiting", &["event", "since", "wait"]),
        ("first_token", &["event", "waited_ms"]),
        ("text_delta", &["event", "text"]),
        ("thought_delta", &["event", "text"]),
        ("call_start", &["event", "id", "index", "name"]),
        ("call_args", &["event", "index", "piece"]),
        (
            "turn_ended",
            &[
                "end", "entry", "event", "reread", "speed", "turn", "usage", "verdict",
            ],
        ),
        ("slip", &["call", "error", "event", "tool"]),
        ("call_planned", &["call", "effects", "event", "tool"]),
        (
            "approval_requested",
            &[
                "always",
                "arguments",
                "call",
                "effects",
                "event",
                "guard",
                "tool",
            ],
        ),
        ("approval_decided", &["answer", "call", "event"]),
        ("call_started", &["allowance", "call", "event", "tool"]),
        (
            "call_finished",
            &["call", "entry", "event", "outcome", "tool"],
        ),
        ("repeat_blocked", &["call", "event", "tool"]),
        (
            "hooked",
            &[
                "entry",
                "event",
                "hook",
                "hook_event",
                "origin",
                "outcome",
                "tool",
            ],
        ),
        ("received", &["entry", "event", "from", "offset", "text"]),
        (
            "inbox_refused",
            &["bytes", "event", "name", "offset", "refusal"],
        ),
        ("posted", &["call", "event", "text", "turn"]),
        ("summary_again", &["event", "usage", "why"]),
        (
            "compacted",
            &["entry", "event", "kept", "summarized", "usage"],
        ),
        ("run_ended", &["event", "stop", "turns"]),
        ("compaction_stopped", &["event", "name", "refusal"]),
        ("images_let_go", &["carried", "count", "event"]),
        ("run_failed", &["event", "name", "refusal"]),
        (
            "journal_repaired",
            &["blobs_removed", "calls", "cut_bytes", "event"],
        ),
        ("branched", &["at", "entry", "event", "head", "price"]),
        (
            "head_switched",
            &["entry", "event", "from", "head", "price", "to"],
        ),
        ("lagged", &["dropped", "event"]),
    ];
    for event in one_of_each() {
        let value = json(&event);
        let keys: Vec<&str> = value
            .as_object()
            .map(|map| map.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let want = expect
            .iter()
            .find(|(name, _)| *name == kind(&event))
            .map(|(_, keys)| *keys);
        assert_eq!(Some(keys.as_slice()), want, "{}", kind(&event));
    }
}

#[test]
fn values_are_the_events_values() {
    let events = one_of_each();
    let by = |name: &str| {
        events
            .iter()
            .find(|event| kind(event) == name)
            .map_or(Value::Null, json)
    };
    assert_eq!(
        by("text_delta")["text"],
        "hi \"there\"\n",
        "text escapes through JSON"
    );
    assert_eq!(by("first_token")["waited_ms"], 40);
    let waiting = by("waiting");
    assert_eq!(waiting["since"], 1_000);
    assert_eq!(waiting["wait"]["kind"], "request_sent");
    assert_eq!(waiting["wait"]["reread_estimate"], 5);
    assert_eq!(waiting["wait"]["first_token_limit_ms"], 900);
    let ended = by("turn_ended");
    assert_eq!(ended["end"], "stop", "the outcome line's last field");
    assert_eq!(ended["reread"], 5);
    assert_eq!(
        ended["verdict"]["met"]["floor"], 70,
        "the verdict as the journal writes it: {ended}"
    );
    assert_eq!(ended["usage"]["prompt"], 80, "{ended}");
    assert_eq!(by("run_ended")["stop"], "end_turn");
    let compacted = by("compacted");
    assert_eq!(compacted["summarized"], 9, "{compacted}");
    assert_eq!(
        compacted["kept"], "unfinished",
        "whether the turn kept had its answer: {compacted}"
    );
    assert_eq!(
        compacted["entry"],
        EntryId::from_bytes([7; 16]).to_string(),
        "the entry that holds the summary"
    );
    assert_eq!(compacted["usage"]["prompt"], 80, "{compacted}");
    assert_eq!(compacted["usage"]["completion"], 12, "{compacted}");
    let stopped = by("compaction_stopped");
    assert_eq!(stopped["name"], "summary_cut");
    assert_eq!(
        stopped["refusal"],
        "summary_cut: the summary was cut — the run goes on"
    );
    let failed = by("run_failed");
    assert_eq!(failed["name"], "busy");
    assert_eq!(failed["refusal"], "busy: another run is open — wait for it");
    assert_eq!(by("lagged")["dropped"], 3);
    assert_eq!(by("journal_repaired")["cut_bytes"], 12);
    assert_eq!(by("journal_repaired")["blobs_removed"], 2);
    assert_eq!(by("journal_repaired")["calls"][0]["result"], "not_run");
}

#[test]
fn a_head_event_names_its_heads_and_entries() {
    let branched = json(&branched(Price::NotReported));
    assert_eq!(branched["head"], "try-1");
    assert_eq!(branched["at"], EntryId::from_bytes([5; 16]).to_string());
    assert_eq!(branched["entry"], EntryId::from_bytes([6; 16]).to_string());
    let switched = json(&switched(Price::NotReported));
    assert_eq!(switched["from"], "main");
    assert_eq!(switched["head"], "try-1");
    assert_eq!(switched["to"], EntryId::from_bytes([5; 16]).to_string());
    assert_eq!(switched["entry"], EntryId::from_bytes([7; 16]).to_string());
}

#[test]
fn every_price_has_its_own_kind_and_an_unknown_figure_is_null_never_zero() {
    let prices = [
        (
            Price::Floor {
                prompt: Tokens::new(80),
                floor: Tokens::new(70),
                reread: Tokens::new(10),
                time: Some(Millis::new(25)),
            },
            literal!({"kind": "floor", "prompt": 80, "floor": 70, "reread": 10, "time_ms": 25}),
        ),
        (
            Price::Floor {
                prompt: Tokens::new(80),
                floor: Tokens::new(70),
                reread: Tokens::new(10),
                time: None,
            },
            literal!({"kind": "floor", "prompt": 80, "floor": 70, "reread": 10, "time_ms": null}),
        ),
        (
            Price::NoFloor {
                prompt: Tokens::new(40),
                time: Some(Millis::new(9)),
            },
            literal!({"kind": "no_floor", "prompt": 40, "time_ms": 9}),
        ),
        (Price::NotReported, literal!({"kind": "not_reported"})),
        (
            Price::Unknown {
                missing: Capability::Reuse,
            },
            literal!({"kind": "unknown", "missing": "reuse"}),
        ),
        (
            Price::ImageUnavailable {
                entry: EntryId::from_bytes([9; 16]),
                why: Unavailability::OverBound,
            },
            literal!({
                "kind": "image_unavailable",
                "entry": EntryId::from_bytes([9; 16]).to_string(),
                "why": "over_bound",
            }),
        ),
    ];
    for (price, want) in prices {
        let value = json(&branched(price));
        assert_eq!(value["price"], want, "{value}");
    }
}

#[test]
fn every_wait_names_what_is_waited_for() {
    let call = || CallId::new("c1");
    let retry = Wait::Retry {
        attempt: 1,
        of: 5,
        after: Millis::new(250),
        cause: RetryCause::Status(503),
        why: Refusal::of(&"http_503: the server is busy — try again"),
    };
    let waits = [
        (
            Wait::RequestSent {
                reread_estimate: None,
                first_token_limit: None,
            },
            "request_sent",
        ),
        (retry, "retry"),
        (Wait::Approval { call: call() }, "approval"),
        (Wait::Tool { call: call() }, "tool"),
    ];
    for (wait, name) in waits {
        let value = json(&Event::Waiting {
            wait,
            since: UnixMillis::new(7),
        });
        assert_eq!(value["wait"]["kind"], name, "{value}");
    }
    let approval = json(&Event::Waiting {
        wait: Wait::Approval { call: call() },
        since: UnixMillis::new(7),
    });
    assert_eq!(
        approval["wait"],
        literal!({"kind": "approval", "call": "c1"}),
        "the call the wait is for"
    );
}

#[test]
fn a_retry_wait_says_which_retry_of_how_many_after_how_long_and_what_refused() {
    let wait = |cause| {
        json(&Event::Waiting {
            wait: Wait::Retry {
                attempt: 2,
                of: 5,
                after: Millis::new(2_000),
                cause,
                why: Refusal::of(&"http: the server answered 429 — wait"),
            },
            since: UnixMillis::new(7),
        })
    };
    assert_eq!(
        wait(RetryCause::Status(429))["wait"],
        literal!({
            "kind": "retry", "attempt": 2, "of": 5, "after_ms": 2_000, "status": 429,
            "why": "http: the server answered 429 — wait"
        }),
        "a status refused the attempt: the retry's number, the rule's count, the wait and the status"
    );
    assert_eq!(
        wait(RetryCause::Connect)["wait"]["status"],
        Value::Null,
        "no answer has no status, and the line says null and not 0"
    );
}

#[test]
fn a_planned_call_lists_each_kind_of_effect_by_name() {
    let effects = vec![
        Effect::Read(work_path("a.txt")),
        Effect::Write(work_path("a.txt")),
        Effect::Network {
            host: "example.test".to_owned(),
        },
        Effect::Process {
            command: "ls -l".to_owned(),
            cwd: work_path("."),
            runs: tongs_core::tools::Runs::Foreground,
        },
        Effect::Host {
            class: "clipboard".to_owned(),
        },
    ];
    let value = json(&Event::CallPlanned {
        call: CallId::new("c1"),
        tool: ToolName::new("shell"),
        effects,
    });
    assert_eq!(value["call"], "c1");
    assert_eq!(value["tool"], "shell");
    assert_eq!(
        value["effects"],
        literal!([
            {"kind": "read", "path": "a.txt"},
            {"kind": "write", "path": "a.txt"},
            {"kind": "network", "host": "example.test"},
            {"kind": "process", "command": "ls -l", "cwd": "."},
            {"kind": "host", "class": "clipboard"},
        ]),
        "{value}"
    );
}

#[test]
fn an_approval_request_carries_what_the_approver_was_handed() {
    let handed = request();
    let value = json(&Event::ApprovalRequested {
        call: CallId::new("c1"),
        request: Arc::clone(&handed),
    });
    assert_eq!(value["tool"], "write");
    assert_eq!(value["arguments"], "{\"path\":\"a.txt\"}");
    assert_eq!(
        value["effects"],
        literal!([{"kind": "write", "path": "a.txt"}])
    );
    assert_eq!(
        value["always"],
        handed.always_key().to_string(),
        "what an \"always\" answer would cover, as its own text"
    );
    assert!(
        value["always"]
            .as_str()
            .is_some_and(|key| key.starts_with("write:write:")),
        "{value}"
    );
    assert!(
        value["guard"].is_null(),
        "an ordinary request has no guard: {value}"
    );
}

#[test]
fn a_request_for_a_protected_write_says_why_it_asks() {
    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default());
    let plan = Plan::new(
        tongs_core::tools::ToolName::new("write").unwrap(),
        "{\"path\":\".git/config\"}",
        vec![Effect::Write(work_path(".git/config"))],
    );
    let Judgment::Ask(request) = gate.judge(&plan) else {
        panic!("a protected write asks");
    };
    let value = json(&Event::ApprovalRequested {
        call: CallId::new("c1"),
        request: Arc::new(request),
    });
    assert_eq!(value["guard"], "protected: .git", "{value}");
    assert_eq!(value["always"], "", "it offers no always: {value}");
}

#[test]
fn every_answer_and_allowance_has_its_own_kind() {
    let always = request().always_key().clone();
    let refusal =
        Refusal::of(&"approval_transport: permission could not be asked for — check the host");
    let answers = [
        (
            ApprovalAnswer::Allowed(Allowance::Once),
            literal!({"kind": "allowed", "allowance": {"kind": "once"}}),
        ),
        (
            ApprovalAnswer::Allowed(Allowance::Always(always.clone())),
            literal!({"kind": "allowed", "allowance": {"kind": "always", "key": always.to_string()}}),
        ),
        (
            ApprovalAnswer::Rejected {
                why: "not now".to_owned(),
            },
            literal!({"kind": "rejected", "why": "not now"}),
        ),
        (ApprovalAnswer::Withdrawn, literal!({"kind": "withdrawn"})),
        (
            ApprovalAnswer::Failed { refusal },
            literal!({
                "kind": "failed",
                "refusal": "approval_transport: permission could not be asked for — check the host",
                "name": "approval_transport",
            }),
        ),
    ];
    for (answer, want) in answers {
        let value = json(&Event::ApprovalDecided {
            call: CallId::new("c1"),
            answer,
        });
        assert_eq!(value["answer"], want, "{value}");
    }
    let allowances = [
        (Allowance::ByPolicy, "by_policy"),
        (Allowance::Once, "once"),
        (Allowance::Granted, "granted"),
        (Allowance::Always(always), "always"),
        (Allowance::ByRule("shell(git status)".to_owned()), "by_rule"),
        (Allowance::ByMode(ApprovalMode::Edits), "by_mode"),
    ];
    for (allowance, name) in allowances {
        let value = json(&Event::CallStarted {
            call: CallId::new("c1"),
            tool: ToolName::new("write"),
            allowance,
        });
        assert_eq!(value["allowance"]["kind"], name, "{value}");
    }
    let started = |allowance| {
        json(&Event::CallStarted {
            call: CallId::new("c1"),
            tool: ToolName::new("write"),
            allowance,
        })
    };
    assert_eq!(
        started(Allowance::ByRule("shell(git status)".to_owned()))["allowance"]["rule"],
        "shell(git status)"
    );
    assert_eq!(
        started(Allowance::ByMode(ApprovalMode::Edits))["allowance"]["mode"],
        "edits"
    );
}

#[test]
fn every_outcome_of_a_call_has_its_own_kind_and_unreported_times_are_null() {
    let refusal = Refusal::of(&"bad_arguments: read: no path — send the call again");
    let outcomes = [
        (
            CallOutcome::Output {
                exit: Some(0),
                bytes: Bytes::new(3),
                preview: Arc::from("ok\n"),
                took: Millis::new(7),
                images: vec![ImageRef {
                    sha256: BlobHash::of(b"x"),
                    media: ImageMedia::Png,
                    bytes: Bytes::new(94),
                    width: 8,
                    height: 6,
                }],
                said: Said::Nothing,
            },
            literal!({"kind": "output", "exit": 0, "bytes": 3, "preview": "ok\n", "took_ms": 7, "images": [{"media": "png", "width": 8, "height": 6, "bytes": 94}]}),
        ),
        (
            CallOutcome::Output {
                exit: None,
                bytes: Bytes::new(0),
                preview: Arc::from(""),
                took: Millis::new(1),
                images: Vec::new(),
                said: Said::Nothing,
            },
            literal!({"kind": "output", "exit": null, "bytes": 0, "preview": "", "took_ms": 1, "images": []}),
        ),
        (
            CallOutcome::Failed {
                error: ErrorName::new("bad_arguments").unwrap(),
                refusal: refusal.clone(),
                took: None,
            },
            literal!({
                "kind": "failed",
                "error": "bad_arguments",
                "refusal": refusal.text(),
                "name": "bad_arguments",
                "took_ms": null,
            }),
        ),
        (
            CallOutcome::Rejected {
                why: "not now".to_owned(),
                remembered: true,
            },
            literal!({"kind": "rejected", "why": "not now", "remembered": true}),
        ),
        (
            CallOutcome::Cancelled {
                took: Some(Millis::new(5)),
            },
            literal!({"kind": "cancelled", "took_ms": 5}),
        ),
        (CallOutcome::NotRun, literal!({"kind": "not_run"})),
    ];
    for (outcome, want) in outcomes {
        let value = json(&Event::CallFinished {
            call: CallId::new("c1"),
            tool: ToolName::new("read"),
            entry: EntryId::from_bytes([4; 16]),
            outcome,
            change: None,
            todo: None,
        });
        assert_eq!(value["outcome"], want, "{value}");
        assert_eq!(value["entry"], EntryId::from_bytes([4; 16]).to_string());
    }
}

#[test]
fn a_turn_that_ended_short_says_how_in_the_same_word_the_outcome_line_uses() {
    let ended = Event::TurnEnded {
        turn: 2,
        speed: None,
        entry: EntryId::from_bytes([2; 16]),
        end: TurnEnd::Partial {
            ended: Ended::Cancelled,
        },
        usage: Usage {
            reused: Reused::NotReported,
            completion: None,
        },
        reread: None,
        verdict: Verdict::NotReported,
        cache_break: None,
        model: None,
    };
    let value = json(&ended);
    assert_eq!(value["end"], "cancelled");
    assert_eq!(value["reread"], Value::Null, "no counts: null, not 0");
}

#[test]
fn the_session_line_names_the_session_and_where_its_journal_is() {
    let text = session_line(
        &SessionId::from_bytes([0xab; 16]),
        Path::new("/state/sessions"),
    );
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    assert_eq!(value["event"], "session");
    assert_eq!(value["session"], "ab".repeat(16));
    assert_eq!(value["journal"], "/state/sessions");
    assert!(
        EVENTS.iter().any(|(name, _)| *name == "session"),
        "the first line's kind is in the table"
    );
}

#[test]
fn a_compaction_run_names_itself_and_what_it_waits_for() {
    let started = json(&Event::RunStarted {
        how: RunStart::Compaction,
        engine: EngineId {
            backend: "llama.cpp".to_owned(),
            served_model: ModelName::new("m"),
            fingerprint: "ab".repeat(32),
        },
    });
    assert_eq!(started["how"], "compaction", "{started}");
    let waiting = json(&Event::Waiting {
        wait: Wait::Summary,
        since: UnixMillis::new(5),
    });
    assert_eq!(waiting["wait"]["kind"], "summary", "{waiting}");
    let ended = json(&Event::RunEnded {
        stop: Stop::Compacted,
        turns: 0,
    });
    assert_eq!(ended["stop"], "compacted", "{ended}");
    assert_eq!(
        ended["turns"], 0,
        "a compaction runs no model turn: {ended}"
    );
}

#[test]
fn turn_ended_omits_cache_break_when_none_and_serializes_it_when_present() {
    let clean = turn_ended();
    let clean_line = line(&clean);
    let clean_value: Value = serde_json::from_str(&clean_line).unwrap();
    assert!(
        clean_value
            .as_object()
            .is_some_and(|obj| !obj.contains_key("cache_break")),
        "a turn without a break omits `cache_break` completely: {clean_line}"
    );
    let mut with_break = clean;
    if let Event::TurnEnded { cache_break, .. } = &mut with_break {
        *cache_break = Some(Box::new(CacheBreak::ClientMoved {
            diff: PrefixDiff::ItemDiverged {
                index: 1,
                role: ItemRole::User,
                matched_bytes: Bytes::new(42),
                why: Some(LocalWhy::Compaction),
            },
        }));
    }
    let broken = json(&with_break);
    assert_eq!(
        broken["cache_break"],
        literal!({
            "side": "client_moved",
            "kind": "item_diverged",
            "index": 1,
            "role": "user",
            "matched_bytes": 42,
            "why": "compaction",
        }),
        "item_diverged serializes its typed fields: {broken}"
    );
    if let Event::TurnEnded { cache_break, .. } = &mut with_break {
        *cache_break = Some(Box::new(CacheBreak::ClientMoved {
            diff: PrefixDiff::TopFieldChanged {
                field: FieldDiff::ReasoningEffort,
            },
        }));
    }
    assert_eq!(
        json(&with_break)["cache_break"],
        literal!({
            "side": "client_moved",
            "kind": "top_field_changed",
            "field": "reasoning_effort",
        }),
        "top_field_changed names its field"
    );
    if let Event::TurnEnded { cache_break, .. } = &mut with_break {
        *cache_break = Some(Box::new(CacheBreak::ServerDropped {
            matched_items: 3,
            matched_bytes: Bytes::new(240),
            cause: ServerCause::TemplateReasoningStrip {
                last_assistant_index: 2,
            },
        }));
    }
    assert_eq!(
        json(&with_break)["cache_break"],
        literal!({
            "side": "server_dropped",
            "matched_items": 3,
            "matched_bytes": 240,
            "cause": {
                "kind": "template_reasoning_strip",
                "last_assistant_index": 2,
            },
        }),
        "server_dropped serializes its matched span and cause"
    );
}
