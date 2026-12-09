//! The baseline error classifier (design §6.3): which engine errors are sent again, after how long, and which one is
//! the context being full.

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
}

/// PIN(2026-12-09): 2 retries, after 1 s and 4 s — design value, design §6.3.
const AFTER_MS: [u64; 2] = [1_000, 4_000];
/// PIN(2026-12-09): `Retry-After` capped at 30 s — design value, design §6.3.
const RETRY_AFTER_CAP_MS: u64 = 30_000;

impl Default for Retries {
    /// Design §6.3: up to 2 retries, after 1 s and 4 s, or after `Retry-After` capped at 30 s.
    fn default() -> Self {
        Self {
            after: AFTER_MS.into_iter().map(Millis::new).collect(),
            retry_after_cap: Millis::new(RETRY_AFTER_CAP_MS),
        }
    }
}

/// What the run does with a failed attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Send it again after this wait.
    Retry(Millis),
    /// The context is full: end the run [`super::RunError::ContextFull`] with the engine's error.
    ContextFull(ServerError),
    /// End the run with the error.
    Fail,
}

/// The `type` bloomery and llama-server give a request longer than the context (`docs/serving.md:1507`).
const CONTEXT_FULL: &str = "exceed_context_size_error";

/// What to do after `error`, when `retried` retries were made already. A retry is for an attempt no stream began on:
/// `Connect`, or `Http` 502, 503 or 504; it waits the server's `Retry-After`, capped, else the rule's next wait.
pub(crate) fn next(error: &EngineError, retried: usize, rule: &Retries) -> Next {
    let retry_after = match error {
        EngineError::Http { status, error, .. }
            if *status == 400 && error.kind.as_deref() == Some(CONTEXT_FULL) =>
        {
            return Next::ContextFull(error.clone());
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
