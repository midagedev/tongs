//! The event log: every kind named, every line one JSON object with a sorted `event` first-class key.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use tongs_core::engine::{CallId, EngineId, ModelName, ToolName};
use tongs_core::entry::{Ended, ErrorName, ToolResult};
use tongs_core::events::{Event, Refusal, RunStart, TurnEnd, Wait};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::journal::RepairedCall;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::Stop;
use tongs_core::tools::Millis;
use tongs_core::units::{Bytes, Tokens, UnixMillis};

use super::{EVENTS, json, kind, line, session_line};

/// One event of every variant of the core's [`Event`].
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
        Event::TurnStarted { turn: 1 },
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
        Event::TurnEnded {
            turn: 1,
            entry: EntryId::from_bytes([1; 16]),
            end: TurnEnd::Answered {
                finish: Some("stop".to_owned()),
            },
            usage: Usage {
                reused,
                completion: Some(Tokens::new(9)),
            },
            reread: Some(Tokens::new(5)),
            verdict: Verdict::Met {
                floor: Tokens::new(70),
                cached: Tokens::new(75),
            },
        },
        Event::Slip {
            call: CallId::new("c1"),
            tool: ToolName::new("read"),
            error: ErrorName::new("unknown_tool").unwrap(),
        },
        Event::RunEnded {
            stop: Stop::EndTurn,
            turns: 1,
        },
        Event::RunFailed {
            refusal: Refusal::of(&"busy: another run is open — wait for it"),
        },
        Event::JournalRepaired {
            cut: Bytes::new(12),
            calls: vec![RepairedCall {
                call: CallId::new("c1"),
                result: ToolResult::NotRun,
            }],
        },
        Event::Lagged { dropped: 3 },
    ]
}

#[test]
fn every_event_has_a_kind_in_the_table_and_the_table_has_no_other() {
    let events = one_of_each();
    let kinds: Vec<&str> = events.iter().map(kind).collect();
    // The session line is the command's own, not an event of the core.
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
    // The schema in `EVENTS` is prose; this pins the keys of the lines a reader parses.
    let expect: [(&str, &[&str]); 14] = [
        ("run_started", &["engine", "event", "how"]),
        ("turn_started", &["event", "turn"]),
        ("waiting", &["event", "since", "wait"]),
        ("first_token", &["event", "waited_ms"]),
        ("text_delta", &["event", "text"]),
        ("thought_delta", &["event", "text"]),
        ("call_start", &["event", "id", "index", "name"]),
        ("call_args", &["event", "index", "piece"]),
        (
            "turn_ended",
            &[
                "end", "entry", "event", "reread", "turn", "usage", "verdict",
            ],
        ),
        ("slip", &["call", "error", "event", "tool"]),
        ("run_ended", &["event", "stop", "turns"]),
        ("run_failed", &["event", "name", "refusal"]),
        ("journal_repaired", &["calls", "cut_bytes", "event"]),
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
    let failed = by("run_failed");
    assert_eq!(failed["name"], "busy");
    assert_eq!(failed["refusal"], "busy: another run is open — wait for it");
    assert_eq!(by("lagged")["dropped"], 3);
    assert_eq!(by("journal_repaired")["cut_bytes"], 12);
    assert_eq!(by("journal_repaired")["calls"][0]["result"], "not_run");
}

#[test]
fn a_turn_that_ended_short_says_how_in_the_same_word_the_outcome_line_uses() {
    let ended = Event::TurnEnded {
        turn: 2,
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
