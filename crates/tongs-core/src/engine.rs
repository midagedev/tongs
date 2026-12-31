use std::fmt;

use serde::{Deserialize, Serialize};

use crate::BoxFuture;
use crate::ids::CacheKey;
use crate::outcome::Usage;
use crate::sight::Declared;
use crate::speed::Told;
use crate::units::{Millis, Tokens, UnixMillis};
use crate::wire::ChatRequest;

pub use tokio_util::sync::CancellationToken;

pub mod image_words;
pub mod openai;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineId {
    pub backend: String,
    pub served_model: ModelName,
    pub fingerprint: String,
}

impl fmt::Display for EngineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} on {} ({})",
            self.served_model, self.backend, self.fingerprint
        )
    }
}

macro_rules! as_received {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn new(text: impl Into<String>) -> Self {
                Self(text.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

as_received!(CallId, "a call id");
as_received!(ToolName, "a tool name");
as_received!(ModelName, "a model name");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub id: CallId,
    pub name: ToolName,
    pub arguments: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<String>,
}

pub const FINISH_STOP: &str = "stop";

impl Answer {
    #[must_use]
    pub fn held_nothing(&self) -> bool {
        self.finish.as_deref() == Some(FINISH_STOP)
            && self.calls.is_empty()
            && self.text.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerError {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delta<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    CallStart {
        index: u32,
        id: &'a str,
        name: &'a str,
    },
    CallArgs {
        index: u32,
        piece: &'a str,
    },
}

pub trait Sink {
    fn delta(&mut self, delta: Delta<'_>);

    fn heard(&mut self) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub answer: Answer,
    pub usage: Usage,
    pub cache_refused: Option<String>,
    pub told: Told,
    pub model: Option<ModelName>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooLong {
    pub error: ServerError,
    pub request: Option<Tokens>,
    pub window: Option<Tokens>,
}

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "context_full: the server refused the request as too long for its context{}: {} — shorten the conversation, or serve the model with a larger context",
            kind_suffix(&self.error),
            self.error.message
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(
        "connect: no response from {url}: {detail} — check that the server runs and the URL is right"
    )]
    Connect { url: String, detail: String },
    #[error(
        "http: the server answered {status}{}: {} — fix what the message names, or retry once the server is ready",
        kind_suffix(error),
        error.message
    )]
    Http {
        status: u16,
        error: ServerError,
        retry_after: Option<RetryAfter>,
    },
    #[error("{0}")]
    ContextFull(TooLong),
    #[error(
        "stream_error: the server sent an error after the answer began{}: {} — send the request again with `resume_run` (a `resume` line in a script)",
        kind_suffix(error),
        error.message
    )]
    StreamError {
        error: ServerError,
        partial: Box<Answer>,
    },
    #[error(
        "stream_cut: the stream ended before the answer's finish and [DONE] had both come — send the request again with `resume_run` (a `resume` line in a script)"
    )]
    StreamCut { partial: Box<Answer> },
    #[error(
        "stream_stalled: the server sent nothing for {idle} after the answer began — the server may be stuck or the link down; send the request again with `resume_run` (a `resume` line in a script)"
    )]
    StreamStalled { idle: Millis, partial: Box<Answer> },
    #[error(
        "first_token_timeout: no first token within {waited} — the server may be loading or busy; send the request again with `resume_run` (a `resume` line in a script)"
    )]
    FirstTokenTimeout { waited: Millis },
    #[error(
        "cancelled: the run's token fired — what arrived is kept; `resume_run` (a `resume` line in a script) asks again"
    )]
    Cancelled { partial: Box<Answer> },
    #[error(
        "malformed: the server sent bytes that are not the protocol: {what} — check that the endpoint serves OpenAI \
         chat completions"
    )]
    Malformed { what: String, partial: Box<Answer> },
}

pub(crate) fn kind_suffix(error: &ServerError) -> String {
    error
        .kind
        .as_ref()
        .map_or_else(String::new, |kind| format!(" (type `{kind}`)"))
}

impl EngineError {
    #[must_use]
    pub fn partial(&self) -> Option<&Answer> {
        match self {
            Self::StreamError { partial, .. }
            | Self::StreamCut { partial }
            | Self::StreamStalled { partial, .. }
            | Self::Cancelled { partial }
            | Self::Malformed { partial, .. } => Some(partial),
            Self::Connect { .. }
            | Self::Http { .. }
            | Self::ContextFull(_)
            | Self::FirstTokenTimeout { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryAfter {
    Delay(Millis),
    At(UnixMillis),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Counted {
    Tokens(Tokens),
    Refused(CountRefusal),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CountRefusal {
    #[error("http_{0}: the server answered the count route with another status")]
    Status(u16),
    #[error("no_count: the server answered the count route with no input token number")]
    NoCount,
    #[error("no_route: this engine has no route that counts a chat request's tokens")]
    NoRoute,
    #[error("count_malformed: {what}")]
    Malformed { what: String },
    #[error("count_unreachable: {detail}")]
    Unreachable { detail: String },
    #[error("count_timeout: the server did not count within {waited}")]
    TimedOut { waited: Millis },
    #[error("cancelled: the run's token fired while the count was asked")]
    Cancelled,
}

impl CountRefusal {
    #[must_use]
    pub const fn ends_asking(&self) -> bool {
        match self {
            Self::Status(404 | 405 | 501)
            | Self::NoRoute
            | Self::NoCount
            | Self::Malformed { .. } => true,
            Self::Status(_)
            | Self::Unreachable { .. }
            | Self::TimedOut { .. }
            | Self::Cancelled => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Released {
    pub states: u64,
    pub slots: u64,
    pub host_bytes: u64,
    pub slot_positions: u64,
    pub gave_back: Option<u64>,
    pub pending: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseError {
    #[error(
        "not_offered: the server does not declare `cache_release` at /props, so nothing was sent"
    )]
    NotOffered,
    #[error("busy: a turn is running, and a release is never sent during one")]
    Busy,
    #[error("release_refused: the server answered the release with {0}")]
    Status(u16),
    #[error("release_malformed: {what}")]
    Malformed { what: String },
    #[error("release_unreachable: {detail}")]
    Unreachable { detail: String },
    #[error("release_timeout: the server did not answer the release within {waited}")]
    TimedOut { waited: Millis },
}

pub trait Engine: Send + Sync {
    fn id(&self) -> &EngineId;

    fn declared_vision(&self) -> Option<Declared> {
        None
    }

    fn context_window(&self) -> Option<Tokens> {
        None
    }

    fn releases_cache(&self) -> bool {
        false
    }

    fn release_cache(
        &self,
        _key: CacheKey,
        _within: std::time::Duration,
    ) -> BoxFuture<'_, Result<Released, ReleaseError>> {
        Box::pin(async { Err(ReleaseError::NotOffered) })
    }

    fn count_input<'a>(
        &'a self,
        _request: &'a ChatRequest,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Counted> {
        Box::pin(async move { Counted::Refused(CountRefusal::NoRoute) })
    }

    fn complete<'a>(
        &'a self,
        request: &'a ChatRequest,
        sink: &'a mut (dyn Sink + Send),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>>;
}

#[cfg(test)]
mod tests;
