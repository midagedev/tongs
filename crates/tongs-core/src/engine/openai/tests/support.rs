//! What the live tests share: a sink that records deltas, a request body, and a transport for a URL.

use std::time::Duration;

use bytes::Bytes;
use serde_json::json;

use super::super::{Delta, Endpoint, Sink, Timeouts, Transport};

pub(super) type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A generous limit for a test that expects no timeout: it is never reached by a passing run.
// PIN(2026-12-09): design value, a test guard.
pub(super) const GENEROUS: Duration = Duration::from_secs(10);

/// What a sink saw, one line per delta, in order.
#[derive(Debug, Default)]
pub(super) struct Recorder(pub(super) Vec<String>);

impl Sink for Recorder {
    fn delta(&mut self, delta: Delta<'_>) {
        self.0.push(match delta {
            Delta::Text(text) => format!("text {text}"),
            Delta::Reasoning(text) => format!("reasoning {text}"),
            Delta::CallStart { index, id, name } => format!("call {index} {id} {name}"),
            Delta::CallArgs { index, piece } => format!("args {index} {piece}"),
        });
    }
}

/// A chat request body, as bytes, the way a caller builds one: the client sends it as it is.
pub(super) fn chat_body(messages: &[(&str, &str)], stream: bool, include_usage: bool) -> Bytes {
    let messages: Vec<_> = messages
        .iter()
        .map(|(role, content)| json!({"role": role, "content": content}))
        .collect();
    let mut body = json!({"model": "tongs-fake", "stream": stream, "messages": messages});
    if include_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    Bytes::from(body.to_string())
}

/// A streaming request of one user message.
pub(super) fn ask(user: &str) -> Bytes {
    chat_body(&[("user", user)], true, false)
}

/// A transport to `url` with no token and the given limits.
pub(super) fn transport_with(url: &str, timeouts: Timeouts) -> Res<Transport> {
    Ok(Transport::new(&Endpoint::parse(url)?, None, timeouts)?)
}

/// A transport to `url` with generous limits and the product's wait for a finished body's end.
pub(super) fn transport(url: &str) -> Res<Transport> {
    transport_with(
        url,
        Timeouts {
            connect: GENEROUS,
            first_byte: GENEROUS,
            ..Timeouts::default()
        },
    )
}

/// A transport to `url` with generous limits whose finished streams wait `drain` for the body's end. A test that
/// decides what the body does after `[DONE]` gives a `drain` that never ends its wait ([`GENEROUS`] or more), or one
/// whose outcome is the same at any length.
pub(super) fn transport_draining(url: &str, drain: Duration) -> Res<Transport> {
    transport_with(
        url,
        Timeouts {
            connect: GENEROUS,
            first_byte: GENEROUS,
            drain,
        },
    )
}
