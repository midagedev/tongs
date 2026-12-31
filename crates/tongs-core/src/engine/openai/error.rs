use std::fmt;

use serde_json::Value;

use super::answer::Answer;
use super::pages::key;
use super::units::{Millis, Tokens, UnixMillis};

use crate::text::cut_chars;

const CONTEXT_FULL_TYPE: &str = "exceed_context_size_error";

const REQUEST_FIELD: &str = "n_prompt_tokens";

const WINDOW_FIELD: &str = key::N_CTX;

const UNREADABLE_CALL_TYPE: &str = "server_error";

const UNREADABLE_CALL_PREFIX: &str = "tool-call markup:";

const UNAVAILABLE_TYPE: &str = "unavailable_error";

const LOADING_MESSAGE: &str = "Loading model";

// PIN(2026-12-09): design value; long enough to show an HTML error page's title and first line, short enough for a line.
const SNIPPET_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerError {
    pub kind: Option<String>,
    pub code: Option<String>,
    pub message: String,
}

impl ServerError {
    #[must_use]
    pub(crate) fn of_body(body: &[u8]) -> Self {
        // WHY: a body that is not JSON is the unparsed case below, which keeps its text; nothing is lost.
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

    fn unparsed(body: &[u8]) -> Self {
        Self {
            kind: None,
            code: None,
            message: snippet(body, SNIPPET_CHARS),
        }
    }

    pub(super) fn is_context_full(&self) -> bool {
        self.kind.as_deref() == Some(CONTEXT_FULL_TYPE)
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadProgress {
    pub step: Option<String>,
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
}

impl LoadProgress {
    #[must_use]
    pub(crate) fn of_body(body: &[u8]) -> Option<Self> {
        let document: Value = serde_json::from_slice(body).ok()?;
        let object = document.as_object()?;
        let step = ["step", "phase"]
            .iter()
            .find_map(|key| object.get(*key).and_then(Value::as_str))
            .filter(|step| !step.is_empty())
            .map(str::to_owned);
        let bytes = |key: &str| object.get(key).and_then(Value::as_u64);
        let progress = Self {
            step,
            bytes_done: bytes("bytes_done"),
            bytes_total: bytes("bytes_total").filter(|total| *total > 0),
        };
        (progress.step.is_some() || progress.bytes_done.is_some() || progress.bytes_total.is_some())
            .then_some(progress)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overflow {
    pub request: Option<Tokens>,
    pub window: Option<Tokens>,
}

impl Overflow {
    pub(crate) fn of_body(body: &[u8]) -> Self {
        let document: Option<Value> = serde_json::from_slice(body).ok();
        let object = document
            .as_ref()
            .and_then(|document| document.get("error"))
            .and_then(Value::as_object);
        let count = |field: &str| {
            object
                .and_then(|object| object.get(field))
                .and_then(Value::as_u64)
                .filter(|tokens| *tokens > 0)
                .map(Tokens::new)
        };
        Self {
            request: count(REQUEST_FIELD),
            window: count(WINDOW_FIELD),
        }
    }
}

pub(super) fn text_of(value: &Value) -> String {
    if let Value::String(text) = value {
        text.clone()
    } else {
        value.to_string()
    }
}

pub(super) fn snippet(bytes: &[u8], limit: usize) -> String {
    cut_chars(String::from_utf8_lossy(bytes).trim(), limit)
}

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

fn tls_of<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a rustls::Error> {
    let mut held = error;
    loop {
        if let Some(tls) = held.downcast_ref::<rustls::Error>() {
            return Some(tls);
        }
        held = held.downcast_ref::<std::io::Error>()?.get_ref()?;
    }
}

const NOT_TLS: &str = "the server did not answer with TLS; is the scheme https right? An address of a server without TLS is written http://";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryAfter {
    Delay(Millis),
    At(UnixMillis),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerState {
    Loading,
    Busy { retry_after: RetryAfter },
    Unauthorized,
}

impl ServerState {
    #[must_use]
    pub fn of_refusal(
        status: u16,
        error: &ServerError,
        retry_after: Option<RetryAfter>,
    ) -> Option<Self> {
        match status {
            401 | 403 => Some(Self::Unauthorized),
            503 if error.kind.as_deref() == Some(UNAVAILABLE_TYPE) => {
                if error.message == LOADING_MESSAGE {
                    Some(Self::Loading)
                } else {
                    retry_after.map(|retry_after| Self::Busy { retry_after })
                }
            }
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Busy { .. } => "busy",
            Self::Unauthorized => "key_refused",
        }
    }

    #[must_use]
    pub const fn next_step(self) -> &'static str {
        match self {
            Self::Loading => {
                "the server answers when its model is loaded; ask again then, or look at its log for how far it is"
            }
            Self::Busy { .. } => {
                "the server cannot take a request now; ask again after the wait it names, or when a running request has finished"
            }
            Self::Unauthorized => {
                "the server wants a credential, or another: put the key in an environment variable and name it (--key-env NAME)"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    Transient { retry_after: Option<RetryAfter> },
    Resumable,
    ContextFull,
    Unreadable,
    Final,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenAiError {
    Connect {
        url: String,
        detail: String,
    },
    Http {
        status: u16,
        error: ServerError,
        retry_after: Option<RetryAfter>,
    },
    ContextFull {
        error: ServerError,
        overflow: Overflow,
    },
    StreamError {
        error: ServerError,
        partial: Answer,
    },
    StreamCut {
        partial: Answer,
        why: String,
    },
    FirstTokenTimeout {
        waited: Millis,
    },
    Malformed {
        what: String,
        partial: Answer,
    },
}

impl OpenAiError {
    #[must_use]
    pub fn retryable(&self) -> Retry {
        match self {
            Self::Connect { .. } => Retry::Transient { retry_after: None },
            Self::Http {
                status,
                error,
                retry_after,
            } => match *status {
                429 | 502..=504 | 520..=524 | 529 | 530 => Retry::Transient {
                    retry_after: *retry_after,
                },
                400 if error.is_context_full() => Retry::ContextFull,
                500 if error.is_unreadable_call() => Retry::Unreadable,
                _ => Retry::Final,
            },
            Self::ContextFull { .. } => Retry::ContextFull,
            Self::StreamError { error, .. } if error.is_unreadable_call() => Retry::Unreadable,
            Self::StreamCut { partial, .. } if partial.finish.is_none() => {
                Retry::Transient { retry_after: None }
            }
            Self::StreamError { .. } | Self::StreamCut { .. } => Retry::Resumable,
            Self::FirstTokenTimeout { .. } | Self::Malformed { .. } => Retry::Final,
        }
    }
}

impl fmt::Display for OpenAiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect { url, detail } => write!(
                f,
                "connect: no response from {url} ({detail}) — check that the server is running and the endpoint is right"
            ),
            Self::Http {
                status,
                error,
                retry_after,
            } => write!(
                f,
                "http_{status}: the server refused the request: {error} — {}",
                refusal_step(
                    *status,
                    ServerState::of_refusal(*status, error, *retry_after)
                )
            ),
            Self::ContextFull { error, .. } => write!(
                f,
                "context_full: the server refused the request as too long for its context: {error} — shorten the conversation, or serve the model with a larger context"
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

pub(super) fn refusal_step(status: u16, state: Option<ServerState>) -> &'static str {
    match (state, status) {
        (Some(state), _) => state.next_step(),
        _ => http_next_step(status),
    }
}

fn http_next_step(status: u16) -> &'static str {
    match status {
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
