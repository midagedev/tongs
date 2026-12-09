//! The engine contract (design §4): what serves ([`EngineId`]) and what an answer is ([`Answer`], [`Call`],
//! [`ServerError`]). These are the engine's words as the journal keeps them; the `Engine` trait and the `OpenAi`
//! adapter that produce them build on these types.
//!
//! Server strings stay strings (R24, design §3.2): a call's id, name and argument string, a finish reason and an
//! error's fields are kept exactly as received and never rewritten from a parsed value, because a re-rendered value can
//! tokenize differently from what the model wrote.

use std::fmt;

use serde::{Deserialize, Serialize};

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
