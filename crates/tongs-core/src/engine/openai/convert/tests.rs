//! The mapping from the wire client's words to the engine contract's, one to one: each wire error, the answer, the counts
//! and the deltas. The match in `convert::error` names every wire variant and has no arm for the rest, so a variant added
//! to the wire layer stops the build there; this table proves what each one becomes and what it carries.

use super::{answer, completion, error};
use crate::engine::openai as wire;
use crate::engine::{self, Delta, EngineError, ModelName, RetryAfter, Sink as _};
use crate::outcome::{Reused, Usage};
use crate::speed::{Pace, Prefill, Rate, Told};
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
        // The run makes these two, from the token and from the idle limit: the wire layer has no twin for either.
        EngineError::StreamStalled { .. } => "StreamStalled",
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
        timed: wire::Timed::default(),
        report: wire::Report::default(),
        model: Some("served-as".to_owned()),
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
    assert_eq!(
        reported.model.as_ref().map(ModelName::as_str),
        Some("served-as"),
        "the model the stream named arrives as the engine contract's name, as sent"
    );

    let bare = completion(wire::Completion {
        answer: wire::Answer::default(),
        reused: wire::Reused::NotReported,
        completion: None,
        cache_refused: None,
        timed: wire::Timed::default(),
        report: wire::Report::default(),
        model: None,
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

    fn heard(&mut self) {
        self.0.push("heard".to_owned());
    }
}

/// Added 2026-12-13: what the connection says reaches the run's sink as it is said, so the run's idle limit hears a server
/// that sends comments and keep-alive lines. FAIL-first: the relay kept it from the sink (the default no-op).
#[test]
fn the_connection_speaking_reaches_the_sink_between_the_deltas() {
    use wire::Sink as _;
    let mut lines = Lines::default();
    let mut relay = super::Relay { sink: &mut lines };
    relay.heard();
    relay.delta(wire::Delta::Text("a"));
    relay.heard();
    assert_eq!(lines.0, ["heard", "text a", "heard"]);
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

fn told_of(prompt: wire::Figures, predicted: wire::Figures) -> Told {
    completion(wire::Completion {
        answer: wire::Answer::default(),
        reused: wire::Reused::NotReported,
        completion: None,
        cache_refused: None,
        timed: wire::Timed { prompt, predicted },
        report: wire::Report::default(),
        model: None,
    })
    .told
}

fn figures(tokens: u64, micros: Option<u64>, milli_per_second: Option<u64>) -> wire::Figures {
    wire::Figures {
        tokens: Some(wire::Tokens::new(tokens)),
        micros,
        milli_per_second,
    }
}

fn pace(tokens: u64, milli: u64) -> Pace {
    Pace {
        tokens: Tokens::new(tokens),
        rate: Rate::try_from(milli).expect("a rate"),
    }
}

#[test]
fn the_servers_own_rates_are_the_figures_and_times_alone_make_them_when_the_rates_are_missing() {
    let own = told_of(
        figures(18, Some(120_119), Some(149_851)),
        figures(5, Some(76_323), Some(52_409)),
    );
    assert_eq!(
        own,
        Told {
            prefill: Some(Prefill(pace(18, 149_851))),
            decode: Some(pace(5, 52_409)),
        },
        "a server that sent its rates: those are the figures"
    );
    // 18 tokens in 0.120119 s is 149.851 a second; 5 in 0.076323 s is 65.511.
    let derived = told_of(
        figures(18, Some(120_119), None),
        figures(5, Some(76_323), None),
    );
    assert_eq!(
        derived,
        Told {
            prefill: Some(Prefill(pace(18, 149_851))),
            decode: Some(pace(5, 65_511)),
        },
        "a server that sent times only: the tokens over the time"
    );
}

#[test]
fn a_phase_with_no_tokens_or_no_rate_and_no_time_has_no_figure_and_a_zero_is_not_a_measurement() {
    assert_eq!(
        told_of(figures(3, None, None), figures(5, None, None)),
        Told::default(),
        "counts and no timing: nothing to say"
    );
    assert_eq!(
        told_of(figures(0, Some(0), Some(0)), figures(5, Some(0), Some(0))),
        Told::default(),
        "a server that did no work writes zeros: no tokens, or tokens over no time, is no rate"
    );
    assert_eq!(
        told_of(
            wire::Figures {
                tokens: None,
                micros: Some(5),
                milli_per_second: Some(5)
            },
            wire::Figures::default()
        ),
        Told::default(),
        "a rate with no token count is not a pace"
    );
}
