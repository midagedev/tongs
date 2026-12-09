//! The error classifier (design §6.3): which engine errors are sent again, after how long, which one is the context
//! being full, and which one is a call the engine could not read.

use std::cmp::min;

use crate::engine::{EngineError, ServerError};
use crate::units::Millis;

/// The retry rule for a refused attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retries {
    /// The wait before each retry when the server sent no `Retry-After`; its length is the number of retries.
    pub after: Vec<Millis>,
    /// The longest a server's `Retry-After` is waited.
    pub retry_after_cap: Millis,
    /// How the engine names a call it could not read; `None` reads no error as one (the baseline classifier does
    /// not know the row, design §6.3), so such an error ends the run with its own name.
    pub unreadable: Option<UnreadableMark>,
}

/// PIN(2026-12-09): 2 retries, after 1 s and 4 s — design value, design §6.3.
const AFTER_MS: [u64; 2] = [1_000, 4_000];
/// PIN(2026-12-09): `Retry-After` capped at 30 s — design value, design §6.3.
const RETRY_AFTER_CAP_MS: u64 = 30_000;

impl Default for Retries {
    /// Design §6.3: up to 2 retries, after 1 s and 4 s, or after `Retry-After` capped at 30 s; no unreadable mark.
    fn default() -> Self {
        Self {
            after: AFTER_MS.into_iter().map(Millis::new).collect(),
            retry_after_cap: Millis::new(RETRY_AFTER_CAP_MS),
            unreadable: None,
        }
    }
}

/// The fields by which an engine says it could not read the model's call: an `Http` 500 or an in-stream error whose
/// `type` is `kind` and whose message starts with `message_prefix` (design §6.3's last row). A server profile names
/// it; nothing else does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableMark {
    /// The error's `type`, as sent.
    pub kind: String,
    /// How the error's message starts.
    pub message_prefix: String,
}

impl UnreadableMark {
    /// bloomery's: `type` `server_error`, the message starting `tool-call markup:`; it gives the case no code of its
    /// own (design §14, ask 8) [u: bloomery `crates/serve/src/api.rs:6049-6056`, streamed `:6371-6374`].
    #[must_use]
    pub fn bloomery() -> Self {
        Self {
            kind: "server_error".to_owned(),
            message_prefix: "tool-call markup:".to_owned(),
        }
    }

    /// Whether `error` is this mark.
    fn marks(&self, error: &ServerError) -> bool {
        error.kind.as_deref() == Some(self.kind.as_str())
            && error.message.starts_with(&self.message_prefix)
    }
}

/// What the run does with a failed attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Send it again after this wait.
    Retry(Millis),
    /// The context is full: end the run [`super::RunError::ContextFull`] with the engine's error.
    ContextFull(ServerError),
    /// The engine could not read the model's call: a `refused` entry, then the one retry design §6.3 gives it.
    Unreadable(ServerError),
    /// End the run with the error.
    Fail,
}

/// The `type` bloomery and llama-server give a request longer than the context (`docs/serving.md:1507`).
const CONTEXT_FULL: &str = "exceed_context_size_error";

/// The status of an unreadable call refused before any stream.
const SERVER_ERROR: u16 = 500;

/// What to do after `error`, when `retried` retries were made already. A retry is for an attempt no stream began on:
/// `Connect`, or `Http` 502, 503 or 504; it waits the server's `Retry-After`, capped, else the rule's next wait.
pub(crate) fn next(error: &EngineError, retried: usize, rule: &Retries) -> Next {
    let unreadable = |sent: &ServerError| {
        rule.unreadable
            .as_ref()
            .is_some_and(|mark| mark.marks(sent))
    };
    let retry_after = match error {
        EngineError::Http { status, error, .. }
            if *status == 400 && error.kind.as_deref() == Some(CONTEXT_FULL) =>
        {
            return Next::ContextFull(error.clone());
        }
        EngineError::Http { status, error, .. } if *status == SERVER_ERROR && unreadable(error) => {
            return Next::Unreadable(error.clone());
        }
        EngineError::StreamError { error, .. } if unreadable(error) => {
            return Next::Unreadable(error.clone());
        }
        EngineError::Http {
            status: 502..=504,
            retry_after,
            ..
        } => *retry_after,
        EngineError::Connect { .. } => None,
        EngineError::Http { .. }
        | EngineError::StreamError { .. }
        | EngineError::StreamCut { .. }
        | EngineError::FirstTokenTimeout { .. }
        | EngineError::Cancelled { .. }
        | EngineError::Malformed { .. } => return Next::Fail,
    };
    match rule.after.get(retried) {
        Some(&wait) => {
            Next::Retry(retry_after.map_or(wait, |asked| min(asked, rule.retry_after_cap)))
        }
        None => Next::Fail,
    }
}
