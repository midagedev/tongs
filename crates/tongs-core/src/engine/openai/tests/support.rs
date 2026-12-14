use std::time::Duration;

use bytes::Bytes;
use serde_json::json;

use super::super::{Delta, Endpoint, Sink, Timeouts, Transport};

pub(super) type Res<T> = Result<T, Box<dyn std::error::Error>>;

// PIN(2026-12-09): design value, a test guard.
pub(super) const GENEROUS: Duration = Duration::from_secs(10);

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

pub(super) fn ask(user: &str) -> Bytes {
    chat_body(&[("user", user)], true, false)
}

pub(super) fn transport_with(url: &str, timeouts: Timeouts) -> Res<Transport> {
    Ok(Transport::new(&Endpoint::parse(url)?, None, timeouts)?)
}

pub(super) fn transport(url: &str) -> Res<Transport> {
    transport_with(
        url,
        Timeouts::default()
            .with_connect(GENEROUS)
            .with_first_byte(GENEROUS),
    )
}

pub(super) fn transport_draining(url: &str, drain: Duration) -> Res<Transport> {
    transport_with(
        url,
        Timeouts::default()
            .with_connect(GENEROUS)
            .with_first_byte(GENEROUS)
            .with_drain(drain),
    )
}
