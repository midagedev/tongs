//! The mapping from the wire client's words to the engine contract's, one to one: each wire error, the answer, the counts
//! and the deltas. The match in `convert::error` names every wire variant and has no arm for the rest, so a variant added
//! to the wire layer stops the build there; this table proves what each one becomes and what it carries.

use super::{answer, completion, error};
use crate::engine::openai as wire;
use crate::engine::{self, Delta, EngineError, RetryAfter, Sink as _};
use crate::outcome::{Reused, Usage};
use crate::units::{Millis, Tokens};

/// An answer with every part filled: text, reasoning, two calls (one with arguments that are not canonical JSON) and a
/// finish reason.
fn arrived() -> wire::Answer {
    wire::Answer {
        text: "It is 4.".to_owned(),
        reasoning: "Two and two.".to_owned(),
        calls: vec![
            wire::Call {
                id: "call_0".to_owned(),
                name: "add".to_owned(),
                arguments: "{\"b\": 2.50,  \"a\":\"\\u00e9\"}".to_owned(),
            },
            wire::Call {
                id: "call_1".to_owned(),
                name: "noop".to_owned(),
                arguments: String::new(),
            },
        ],
        finish: Some("tool_calls".to_owned()),
    }
}

/// The same answer in the engine contract's types.
fn expected() -> engine::Answer {
    engine::Answer {
        text: "It is 4.".to_owned(),
        reasoning: "Two and two.".to_owned(),
        calls: vec![
            engine::Call {
                id: engine::CallId::new("call_0"),
                name: engine::ToolName::new("add"),
                arguments: "{\"b\": 2.50,  \"a\":\"\\u00e9\"}".to_owned(),
            },
            engine::Call {
                id: engine::CallId::new("call_1"),
                name: engine::ToolName::new("noop"),
                arguments: String::new(),
            },
        ],
        finish: Some("tool_calls".to_owned()),
    }
}

fn server_error() -> wire::ServerError {
    wire::ServerError {
        kind: Some("invalid_request_error".to_owned()),
        code: Some("400".to_owned()),
        message: "bad".to_owned(),
    }
}

fn engine_server_error() -> engine::ServerError {
    engine::ServerError {
        kind: Some("invalid_request_error".to_owned()),
        code: Some("400".to_owned()),
        message: "bad".to_owned(),
    }
}

/// Every wire error, once, with every field distinct.
fn every_wire_error() -> Vec<wire::OpenAiError> {
    vec![
        wire::OpenAiError::Connect {
            url: "http://x/v1/chat/completions".to_owned(),
            detail: "refused".to_owned(),
        },
        wire::OpenAiError::Http {
            status: 429,
            error: server_error(),
            retry_after: Some(wire::RetryAfter::Delay(wire::Millis::new(1500))),
        },
        wire::OpenAiError::StreamError {
            error: server_error(),
            partial: arrived(),
        },
        wire::OpenAiError::StreamCut {
            partial: arrived(),
            why: "the connection reset".to_owned(),
        },
        wire::OpenAiError::FirstTokenTimeout {
            waited: wire::Millis::new(30_000),
        },
        wire::OpenAiError::Malformed {
            what: "not an event".to_owned(),
            partial: arrived(),
        },
    ]
}

/// The wire variant's name; a variant added to the wire layer stops the build here until it is named.
fn wire_name(failure: &wire::OpenAiError) -> &'static str {
    match failure {
        wire::OpenAiError::Connect { .. } => "Connect",
        wire::OpenAiError::Http { .. } => "Http",
        wire::OpenAiError::StreamError { .. } => "StreamError",
        wire::OpenAiError::StreamCut { .. } => "StreamCut",
        wire::OpenAiError::FirstTokenTimeout { .. } => "FirstTokenTimeout",
        wire::OpenAiError::Malformed { .. } => "Malformed",
    }
}

/// The engine variant's name, the same way.
fn engine_name(failure: &EngineError) -> &'static str {
    match failure {
        EngineError::Connect { .. } => "Connect",
        EngineError::Http { .. } => "Http",
        EngineError::StreamError { .. } => "StreamError",
        EngineError::StreamCut { .. } => "StreamCut",
        EngineError::FirstTokenTimeout { .. } => "FirstTokenTimeout",
        EngineError::Cancelled { .. } => "Cancelled",
        EngineError::Malformed { .. } => "Malformed",
    }
}

#[test]
fn each_wire_error_becomes_the_engine_error_of_its_name_and_no_two_share_one() {
    let mut seen = Vec::new();
    for failure in every_wire_error() {
        let name = wire_name(&failure);
        let mapped = error(failure);
        assert_eq!(engine_name(&mapped), name, "{name} maps to its twin");
        seen.push(name);
    }
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(
        seen.len(),
        6,
        "six wire variants, six distinct engine variants: {seen:?}"
    );
}

#[test]
fn the_fields_of_each_error_arrive_as_they_were() {
    let mapped: Vec<EngineError> = every_wire_error().into_iter().map(error).collect();
    assert!(
        matches!(&mapped[0], EngineError::Connect { url, detail }
            if url == "http://x/v1/chat/completions" && detail == "refused"),
        "{:?}",
        mapped[0]
    );
    assert!(
        matches!(&mapped[1], EngineError::Http { status: 429, error, retry_after: Some(after) }
            if *error == engine_server_error() && *after == RetryAfter::Delay(Millis::new(1500))),
        "{:?}",
        mapped[1]
    );
    assert!(
        matches!(&mapped[2], EngineError::StreamError { error, partial }
            if *error == engine_server_error() && **partial == expected()),
        "{:?}",
        mapped[2]
    );
    assert!(
        matches!(&mapped[3], EngineError::StreamCut { partial } if **partial == expected()),
        "{:?}",
        mapped[3]
    );
    assert!(
        matches!(&mapped[4], EngineError::FirstTokenTimeout { waited } if *waited == Millis::new(30_000)),
        "{:?}",
        mapped[4]
    );
    assert!(
        matches!(&mapped[5], EngineError::Malformed { what, partial }
            if what == "not an event" && **partial == expected()),
        "{:?}",
        mapped[5]
    );
}

#[test]
fn an_http_error_without_retry_after_keeps_none() {
    let mapped = error(wire::OpenAiError::Http {
        status: 500,
        error: server_error(),
        retry_after: None,
    });
    assert!(
        matches!(
            mapped,
            EngineError::Http {
                retry_after: None,
                ..
            }
        ),
        "{mapped:?}"
    );
}

#[test]
fn an_answer_keeps_every_string_as_received() {
    assert_eq!(answer(arrived()), expected());
}

#[test]
fn counts_and_the_refusal_note_arrive_with_the_answer() {
    let reported = completion(wire::Completion {
        answer: arrived(),
        reused: wire::Reused::Reported {
            prompt: wire::Tokens::new(70),
            cached: wire::Tokens::new(53),
        },
        completion: Some(wire::Tokens::new(12)),
        cache_refused: Some("cache_not_found".to_owned()),
    });
    assert_eq!(reported.answer, expected());
    assert_eq!(
        reported.usage,
        Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(70),
                cached: Tokens::new(53)
            },
            completion: Some(Tokens::new(12)),
        }
    );
    assert_eq!(reported.cache_refused.as_deref(), Some("cache_not_found"));

    let bare = completion(wire::Completion {
        answer: wire::Answer::default(),
        reused: wire::Reused::NotReported,
        completion: None,
        cache_refused: None,
    });
    assert_eq!(
        bare.usage,
        Usage {
            reused: Reused::NotReported,
            completion: None
        }
    );
    assert_eq!(bare.cache_refused, None);
}

/// What an engine sink saw, one line a delta.
#[derive(Default)]
struct Lines(Vec<String>);

impl engine::Sink for Lines {
    fn delta(&mut self, delta: Delta<'_>) {
        self.0.push(match delta {
            Delta::Text(text) => format!("text {text}"),
            Delta::Reasoning(text) => format!("reasoning {text}"),
            Delta::CallStart { index, id, name } => format!("start {index} {id} {name}"),
            Delta::CallArgs { index, piece } => format!("args {index} {piece}"),
        });
    }
}

#[test]
fn every_delta_kind_reaches_the_sink_in_order_and_unchanged() {
    use wire::Sink as _;
    let mut lines = Lines::default();
    let mut relay = super::Relay { sink: &mut lines };
    relay.delta(wire::Delta::Reasoning("think "));
    relay.delta(wire::Delta::Text("say "));
    relay.delta(wire::Delta::CallStart {
        index: 3,
        id: "c",
        name: "n",
    });
    relay.delta(wire::Delta::CallArgs {
        index: 3,
        piece: "{\"a\"",
    });
    assert_eq!(
        lines.0,
        [
            "reasoning think ",
            "text say ",
            "start 3 c n",
            "args 3 {\"a\""
        ]
    );
    // The relay only borrows: the sink is still the caller's.
    lines.delta(Delta::Text("after"));
    assert_eq!(lines.0.len(), 5);
}
