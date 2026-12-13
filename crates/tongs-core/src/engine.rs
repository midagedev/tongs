//! The engine contract (design §4): what serves ([`EngineId`]) and what an answer is ([`Answer`], [`Call`],
//! [`ServerError`]). These are the engine's words as the journal keeps them; the [`Engine`] trait, its [`Sink`] for
//! deltas, its [`Completion`] and its [`EngineError`] are what an adapter implements and the run calls.
//!
//! Server strings stay strings (R24, design §3.2): a call's id, name and argument string, a finish reason and an
//! error's fields are kept exactly as received and never rewritten from a parsed value, because a re-rendered value can
//! tokenize differently from what the model wrote.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::BoxFuture;
use crate::outcome::Usage;
use crate::sight::Declared;
use crate::speed::Told;
use crate::units::{Millis, UnixMillis};
use crate::wire::ChatRequest;

/// The run's cancellation: tokio-util's token (design §4.1), named here so a host and an adapter import one type.
pub use tokio_util::sync::CancellationToken;

pub mod image_words;
pub mod openai;

/// What serves a request (design §4.2): the backend, the served model and the model's fingerprint. Facts, pins and
/// spill files hang on this, never on the URL a server is reached at, which can change each launch.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineId {
    /// The serving software and its device backend, from the engine profile, else `unknown`.
    pub backend: String,
    /// The model name the server serves under, as the request's `model` field sends it.
    pub served_model: ModelName,
    /// A digest of what the server declares about its model and template, else `unknown`.
    pub fingerprint: String,
}

impl fmt::Display for EngineId {
    /// `<served model> on <backend> (<fingerprint>)`, as an error names an engine.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} on {} ({})",
            self.served_model, self.backend, self.fingerprint
        )
    }
}

/// Defines a string newtype for a value kept exactly as received or configured: it is matched, never parsed, so the
/// type checks nothing and only keeps one kind of string from standing in for another.
macro_rules! as_received {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            #[doc = concat!("Wraps ", $what, " as received.")]
            #[must_use]
            pub fn new(text: impl Into<String>) -> Self {
                Self(text.into())
            }

            #[doc = concat!("The ", $what, " as received.")]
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

as_received!(
    /// A tool call's id as the server sent it. Its only rule is the server's.
    CallId,
    "a call id"
);
as_received!(
    /// A tool's name: as the model wrote it in a call, or as a tool choice or a policy grant names it. A name the
    /// model invents is kept as written and answered with an `unknown_tool` error, so no rule is checked here.
    ToolName,
    "a tool name"
);
as_received!(
    /// A model's name as the server serves it and a request's `model` field sends it.
    ModelName,
    "a model name"
);

/// One tool call of an answer, as received (R24).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    /// The id the server gave the call; the `tool` entry that answers it carries the same id.
    pub id: CallId,
    /// The tool's name as the model wrote it.
    pub name: ToolName,
    /// The argument string as received, byte for byte: it is sent back as it came, never re-serialised.
    pub arguments: String,
}

/// What a model turn produced, or what arrived of it before it ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// The visible text.
    pub text: String,
    /// The reasoning text, as the server sent it (`reasoning_content`); empty when none was sent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    /// The tool calls, in the order the server numbered them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    /// The finish reason as received (`stop`, `tool_calls`, `length`, …); `None` when the stream carried none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<String>,
}

/// The finish reason of a model that ended its turn by itself: OpenAI chat's word for it.
pub const FINISH_STOP: &str = "stop";

impl Answer {
    /// Whether the model ended its turn by itself (finish reason `stop`) and said nothing: no text (blank space is no
    /// text) and no call. The one place the rule is written: the run asks again once for such an answer, and
    /// `tongs run -p` names it when the run ends on one, so the two cannot disagree. Reasoning does not count as an
    /// answer: a model that thought and then stopped has not answered. An answer cut at its length limit, one with no
    /// finish reason and one that ended in another finish reason are not this case, whatever they hold.
    #[must_use]
    pub fn held_nothing(&self) -> bool {
        self.finish.as_deref() == Some(FINISH_STOP)
            && self.calls.is_empty()
            && self.text.trim().is_empty()
    }
}

/// An engine's error object as it sent it: `type`, `code` and `message`, each as received.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerError {
    /// The error's `type`, as sent.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The error's `code` as its JSON text (bloomery sends the HTTP status as a number, others a string).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The error's `message`, as sent.
    pub message: String,
}

/// One piece of an answer as it streams, borrowed from the adapter's buffer for the length of one [`Sink::delta`]
/// call (design §4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delta<'a> {
    /// Visible text.
    Text(&'a str),
    /// Reasoning text.
    Reasoning(&'a str),
    /// A tool call begins: its index in the answer, the server's id and the tool's name.
    CallStart {
        /// The call's index, as the server numbers it.
        index: u32,
        /// The call's id, as sent.
        id: &'a str,
        /// The tool's name, as the model wrote it.
        name: &'a str,
    },
    /// A piece of a call's argument string.
    CallArgs {
        /// The call's index.
        index: u32,
        /// The next bytes of its argument string, as sent.
        piece: &'a str,
    },
}

/// Where an adapter hands each delta as it arrives. A sink never blocks and never fails: the run's sink feeds the
/// event stream, which drops for a slow reader rather than wait (design §12).
pub trait Sink {
    /// Takes the next delta.
    fn delta(&mut self, delta: Delta<'_>);

    /// The connection said something: bytes of the answer's body arrived, whatever they hold (a delta, an empty one, a
    /// usage chunk, an SSE comment or a keep-alive line). Called once for each read of the body, before the deltas in it
    /// reach [`Sink::delta`]. The run's idle limit reads it as "the server is alive". Nothing by default.
    fn heard(&mut self) {}
}

/// A finished answer with what its response reported (design §4.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The answer as the server sent it.
    pub answer: Answer,
    /// The prompt, cached and completion counts, or that none came.
    pub usage: Usage,
    /// bloomery's `timings.cache_refused`: the cause the engine named for not reusing a state, as sent.
    pub cache_refused: Option<String>,
    /// What the engine said of its own speed (`timings`): the tokens it read and wrote and how fast.
    pub told: Told,
    /// The `model` of the response's chunks, as sent: what the server says answered, `None` when it says nothing.
    pub model: Option<ModelName>,
}

/// Why an engine did not finish an answer (design §4.1, §6.3). A variant that began a stream carries what arrived of
/// the answer (`partial`); the run journals it as a `partial` entry.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// No response at all.
    #[error(
        "connect: no response from {url}: {detail} — check that the server runs and the URL is right"
    )]
    Connect {
        /// Where the request went.
        url: String,
        /// The transport's own words.
        detail: String,
    },
    /// The server refused the request before a stream began.
    #[error(
        "http: the server answered {status}{}: {} — fix what the message names, or retry once the server is ready",
        kind_suffix(error),
        error.message
    )]
    Http {
        /// The HTTP status.
        status: u16,
        /// The body's `error` object, as sent.
        error: ServerError,
        /// `Retry-After`, when the server sent one in a form that is read.
        retry_after: Option<RetryAfter>,
    },
    /// An `error` event after the stream began; no `[DONE]` follows it.
    #[error(
        "stream_error: the server sent an error after the answer began{}: {} — send the request again with `resume_run` (a `resume` line in a script)",
        kind_suffix(error),
        error.message
    )]
    StreamError {
        /// The engine's error, as sent.
        error: ServerError,
        /// What arrived before it.
        partial: Box<Answer>,
    },
    /// The body ended with neither a finish nor `[DONE]`.
    #[error(
        "stream_cut: the answer ended with neither a finish nor [DONE] — send the request again with `resume_run` (a `resume` line in a script)"
    )]
    StreamCut {
        /// What arrived.
        partial: Box<Answer>,
    },
    /// The stream began and then said nothing for `idle`: the run's idle limit ended it ([`crate::run::Limits::idle`]).
    #[error(
        "stream_stalled: the server sent nothing for {idle} after the answer began — the server may be stuck or the link down; send the request again with `resume_run` (a `resume` line in a script)"
    )]
    StreamStalled {
        /// How long the stream had been silent: the limit.
        idle: Millis,
        /// What arrived before it.
        partial: Box<Answer>,
    },
    /// No first token within the limit.
    #[error(
        "first_token_timeout: no first token within {waited} — the server may be loading or busy; send the request again with `resume_run` (a `resume` line in a script)"
    )]
    FirstTokenTimeout {
        /// How long the adapter waited.
        waited: Millis,
    },
    /// The run's token fired.
    #[error(
        "cancelled: the run's token fired — what arrived is kept; `resume_run` (a `resume` line in a script) asks again"
    )]
    Cancelled {
        /// What arrived.
        partial: Box<Answer>,
    },
    /// Bytes that are not the protocol.
    #[error(
        "malformed: the server sent bytes that are not the protocol: {what} — check that the endpoint serves OpenAI \
         chat completions"
    )]
    Malformed {
        /// What was wrong.
        what: String,
        /// What arrived before it.
        partial: Box<Answer>,
    },
}

/// ` (type `t`)` when the error names a type, else nothing: the `Display` of an engine error shows the type it sent.
pub(crate) fn kind_suffix(error: &ServerError) -> String {
    error
        .kind
        .as_ref()
        .map_or_else(String::new, |kind| format!(" (type `{kind}`)"))
}

impl EngineError {
    /// What arrived of the answer before it ended, for a variant that began a stream.
    #[must_use]
    pub fn partial(&self) -> Option<&Answer> {
        match self {
            Self::StreamError { partial, .. }
            | Self::StreamCut { partial }
            | Self::StreamStalled { partial, .. }
            | Self::Cancelled { partial }
            | Self::Malformed { partial, .. } => Some(partial),
            Self::Connect { .. } | Self::Http { .. } | Self::FirstTokenTimeout { .. } => None,
        }
    }
}

/// A server's `Retry-After`, as the header gave it: kept in the form it came in (R24), so the run, which holds the clock
/// seat, decides what to wait. An engine that sends neither form has no hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryAfter {
    /// A delay: `Retry-After: 120` is 120 seconds, here as milliseconds.
    Delay(Millis),
    /// A date: the instant an HTTP-date names. It is a wait only against a clock, which the run reads.
    At(UnixMillis),
}

/// What serves requests: an adapter for one server (design §4.1). An adapter keeps no session state and journals
/// nothing; the run owns both.
pub trait Engine: Send + Sync {
    /// What serves here.
    fn id(&self) -> &EngineId;

    /// What the server declared of taking images (the vision design §d), when it declared anything: the harness
    /// decides the session's [`crate::sight::Sight`] from this and the host's configuration. An engine that declares
    /// nothing (an OpenAI-wire server, a test engine) says `None`.
    fn declared_vision(&self) -> Option<Declared> {
        None
    }

    /// Sends `request`, hands each delta to `sink` as it arrives, and returns the answer with its counts.
    ///
    /// # Errors
    ///
    /// The [`EngineError`] that ended it; a variant that began a stream carries what arrived.
    ///
    /// # Cancel safety
    ///
    /// When `cancel` fires, the adapter stops reading, closes the connection and returns [`EngineError::Cancelled`]
    /// with what arrived. Dropped at any await, the connection closes and nothing else happens.
    fn complete<'a>(
        &'a self,
        request: &'a ChatRequest,
        sink: &'a mut (dyn Sink + Send),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>>;
}

#[cfg(test)]
mod tests;
