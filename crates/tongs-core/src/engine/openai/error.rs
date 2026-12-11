//! What can go wrong between the request and the end of the answer, named so a caller can match it, and the retry class
//! design §6.3 gives each. Variants follow design §4.1's `EngineError`; where this layer differs, the variant says so.

use std::fmt;

use serde_json::Value;

use super::answer::Answer;
use super::units::{Millis, UnixMillis};

/// The `type` of the 400 a server sends when the prompt does not fit its context (design §6.3, bloomery
/// `docs/serving.md:1507`).
const CONTEXT_FULL_TYPE: &str = "exceed_context_size_error";

/// The `type` of the error a server sends when the model's call cannot be parsed (design §6.3, bloomery
/// `crates/serve/src/api.rs:6049-6056`: it has no code of its own, ask 8).
const UNREADABLE_CALL_TYPE: &str = "server_error";

/// The first words of the message of that error: the only thing that tells it from any other `server_error`.
const UNREADABLE_CALL_PREFIX: &str = "tool-call markup:";

/// Characters of an unparsable body kept as the message of an error that has none of its own.
// PIN(2026-12-09): design value; long enough to show an HTML error page's title and first line, short enough for a line.
const SNIPPET_CHARS: usize = 200;

/// An engine's error object as it sent it (design §4.1): the fields are kept as received and never written back (R24).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerError {
    /// `type`, when the server sent one.
    pub kind: Option<String>,
    /// `code` as text: a string as it is, a number as its digits (bloomery sends the HTTP status), any other value as
    /// its JSON text; `None` for an absent or null code.
    pub code: Option<String>,
    /// `message`; for a body with no error object, the first 200 characters of the body.
    pub message: String,
}

impl ServerError {
    /// The error an HTTP error body or an in-stream `error` event holds.
    ///
    /// Three shapes are read: `{"error": {...}}` (OpenAI, llama-server, bloomery), `{"error": "text"}`, and the flat
    /// `{"message": ..., "type": ..., "code": ...}` some servers send. A body that is none of them is not an error
    /// object: its first [`SNIPPET_CHARS`] characters become the message, so a proxy's HTML page still says what it
    /// was, and `kind` and `code` stay `None`.
    #[must_use]
    pub(crate) fn of_body(body: &[u8]) -> Self {
        // R4 reason: a body that is not JSON is the unparsed case below, which keeps its text; nothing is lost.
        let parsed: Option<Value> = serde_json::from_slice(body).ok();
        if let Some(Value::Object(top)) = &parsed {
            if let Some(error) = top.get("error").filter(|error| !error.is_null()) {
                return Self::of_value(error);
            }
            if top.contains_key("message") {
                return Self::of_value(&Value::Object(top.clone()));
            }
        }
        Self::unparsed(body)
    }

    /// The error an `error` field holds: an object, or a bare string.
    #[must_use]
    pub(crate) fn of_value(error: &Value) -> Self {
        let Some(object) = error.as_object() else {
            return Self {
                kind: None,
                code: None,
                message: text_of(error),
            };
        };
        let text = |key: &str| {
            object
                .get(key)
                .filter(|value| !value.is_null())
                .map(text_of)
        };
        Self {
            kind: text("type"),
            code: text("code"),
            message: text("message").unwrap_or_default(),
        }
    }

    /// A body that is not an error object: no `type`, no `code`, the start of the body as the message.
    fn unparsed(body: &[u8]) -> Self {
        Self {
            kind: None,
            code: None,
            message: snippet(body, SNIPPET_CHARS),
        }
    }

    /// Whether this is the server saying it could not parse the model's tool call (design §6.3, last row).
    fn is_unreadable_call(&self) -> bool {
        self.kind.as_deref() == Some(UNREADABLE_CALL_TYPE)
            && self.message.starts_with(UNREADABLE_CALL_PREFIX)
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        match (&self.kind, &self.code) {
            (Some(kind), Some(code)) => write!(f, " (type {kind}, code {code})"),
            (Some(kind), None) => write!(f, " (type {kind})"),
            (None, Some(code)) => write!(f, " (code {code})"),
            (None, None) => Ok(()),
        }
    }
}

/// A JSON value as text: a string as it is, any other value as its JSON text (R24: nothing is parsed further).
pub(super) fn text_of(value: &Value) -> String {
    if let Value::String(text) = value {
        text.clone()
    } else {
        value.to_string()
    }
}

/// The first `limit` characters of `bytes` as text, trimmed, with `…` when it was cut: for a message about bytes that
/// are not the protocol, which may be anything (an HTML page, binary).
pub(super) fn snippet(bytes: &[u8], limit: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim();
    let mut kept: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        kept.push('…');
    }
    kept
}

/// An error and its causes, outermost first, joined by `: `.
pub(super) fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        text.push_str(": ");
        text.push_str(&next.to_string());
        cause = next.source();
    }
    text
}

/// What a person is told when no response came: the causes ([`chain`]), except for a server that answered a TLS client in
/// plain text, which is told as the one thing that is wrong. rustls reports that as a corrupt message of a content type it
/// does not know, a variant name that says nothing to the person who typed `https://` at an `http` server.
pub(super) fn connect_detail(error: &(dyn std::error::Error + 'static)) -> String {
    let mut link: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(cause) = link {
        if matches!(
            tls_of(cause),
            Some(rustls::Error::InvalidMessage(
                rustls::InvalidMessage::InvalidContentType
            ))
        ) {
            return NOT_TLS.to_owned();
        }
        link = cause.source();
    }
    chain(error)
}

/// The rustls error `error` is or holds. It sits inside `io::Error`s, which wrap what they hold and whose own `source`
/// skips it (the connector wraps the handshake's `io::Error` in another), so each is asked for the error inside it.
fn tls_of<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a rustls::Error> {
    let mut held = error;
    loop {
        if let Some(tls) = held.downcast_ref::<rustls::Error>() {
            return Some(tls);
        }
        held = held.downcast_ref::<std::io::Error>()?.get_ref()?;
    }
}

/// The detail of an `https` address whose server answered in plain text.
const NOT_TLS: &str = "the server did not answer with TLS; is the scheme https right? An address of a server without TLS is written http://";

/// A `Retry-After` as the server wrote it (RFC 9110, section 10.2.3): a number of seconds, or the date after which to ask
/// again. The date stays the instant it names: turning it into a wait needs the clock, which is the run's seat, so this
/// layer never does (R18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryAfter {
    /// Seconds from the answer, as milliseconds.
    Delay(Millis),
    /// An HTTP-date: the instant the server named.
    At(UnixMillis),
}

/// What design §6.3 does with a failure: the class a caller's retry loop reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    /// Send the same request again: a connect failure, or a 429, 502, 503, 504 or 529. After `retry_after` when the
    /// server named one, else after the caller's own back-off (the run's rule: `run::Retries`).
    Transient {
        /// The server's `Retry-After`.
        retry_after: Option<RetryAfter>,
    },
    /// Never retried on its own. The partial answer is kept and the host may resume with an exact repeat of the
    /// request: a cut stream, or an error event after the stream began.
    Resumable,
    /// The prompt does not fit the server's context: compact, then ask again (design: M2b).
    ContextFull,
    /// The server could not parse the model's tool call: ask again once under a tighter constraint (design: M2a).
    Unreadable,
    /// No retry: the run fails naming the error.
    Final,
}

/// Why a request or its answer failed. The variants are design §4.1's `EngineError` less `Cancelled`, which the adapter
/// adds where it holds the cancellation token; the stream variants carry what arrived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenAiError {
    /// No response at all: the name did not resolve, nothing listened, the TLS handshake failed, the connect limit ran
    /// out, or the server closed the connection before it answered.
    Connect {
        /// The URL the request went to.
        url: String,
        /// The causes, innermost last, as the layers below report them.
        detail: String,
    },
    /// The server refused before the stream began: any status but 200. Unlike design §4.1, a body that is not an error
    /// object still keeps the status (its start is the message), because §6.3 classifies by status and a proxy's
    /// HTML 502 must stay retryable.
    Http {
        /// The status.
        status: u16,
        /// The error object, or the start of the body.
        error: ServerError,
        /// `Retry-After`, in either of its forms; a value that is neither is no hint.
        retry_after: Option<RetryAfter>,
    },
    /// An `error` event after the stream began; no `[DONE]` follows it.
    StreamError {
        /// The error object.
        error: ServerError,
        /// What arrived before it.
        partial: Answer,
    },
    /// The body ended, or the connection failed, before both a finish reason and `[DONE]` arrived.
    StreamCut {
        /// What arrived.
        partial: Answer,
        /// What was missing, or the connection error. Not in design §4.1: a cut with no cause cannot be told from a reset.
        why: String,
    },
    /// No byte of the response body arrived within the first-byte limit. Design §4.1 calls the wait a first token's;
    /// this layer measures to the first byte of the body, which a server that sends its head and a role event early
    /// ends sooner (see [`Timeouts`](super::Timeouts)).
    FirstTokenTimeout {
        /// How long the client waited.
        waited: Millis,
    },
    /// Bytes that are not the protocol: a body that is not JSON, a 200 that is not an event stream, a tool call with no
    /// name, a count that overflows.
    Malformed {
        /// What was wrong, with the start of the offending bytes where there are any.
        what: String,
        /// What arrived before it; empty before the stream began.
        partial: Answer,
    },
}

impl OpenAiError {
    /// The class design §6.3 gives this failure. Classification only: nothing here retries.
    #[must_use]
    pub fn retryable(&self) -> Retry {
        match self {
            Self::Connect { .. } => Retry::Transient { retry_after: None },
            Self::Http {
                status,
                error,
                retry_after,
            } => match *status {
                429 | 502..=504 | 529 => Retry::Transient {
                    retry_after: *retry_after,
                },
                400 if error.kind.as_deref() == Some(CONTEXT_FULL_TYPE) => Retry::ContextFull,
                500 if error.is_unreadable_call() => Retry::Unreadable,
                _ => Retry::Final,
            },
            Self::StreamError { error, .. } if error.is_unreadable_call() => Retry::Unreadable,
            Self::StreamError { .. } | Self::StreamCut { .. } => Retry::Resumable,
            Self::FirstTokenTimeout { .. } | Self::Malformed { .. } => Retry::Final,
        }
    }
}

/// `<name>: <what> — <next step>` (R3, design §12).
impl fmt::Display for OpenAiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect { url, detail } => write!(
                f,
                "connect: no response from {url} ({detail}) — check that the server is running and the endpoint is right"
            ),
            Self::Http { status, error, .. } => write!(
                f,
                "http_{status}: the server refused the request: {error} — {}",
                http_next_step(*status)
            ),
            Self::StreamError { error, .. } => write!(
                f,
                "stream_error: the server failed after the answer began: {error} — the partial answer is kept; `resume_run` (a `resume` line in a script) sends the same request again"
            ),
            Self::StreamCut { why, .. } => write!(
                f,
                "stream_cut: {why} — the partial answer is kept; `resume_run` (a `resume` line in a script) sends the same request again"
            ),
            Self::FirstTokenTimeout { waited } => write!(
                f,
                "first_token_timeout: no byte of the answer arrived in {waited} — the server may be reading a long prompt; raise the limit or check the server"
            ),
            Self::Malformed { what, .. } => write!(
                f,
                "malformed: {what} — the endpoint is not answering the OpenAI chat protocol"
            ),
        }
    }
}

impl std::error::Error for OpenAiError {}

/// What a person does about a refusal with this status.
fn http_next_step(status: u16) -> &'static str {
    match status {
        401 | 403 => "check the credential the endpoint needs",
        404 => "check the endpoint's address and path",
        429 | 529 => {
            "the server is rate limiting; wait before asking again (this layer does not retry it; the run does)"
        }
        500..=599 => "the server failed; ask again, or look at its log",
        _ => "the server will not take this request as it is",
    }
}

#[cfg(test)]
mod tests;
