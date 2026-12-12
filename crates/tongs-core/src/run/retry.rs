//! The error classifier and the retry policy (design §6.3): which engine errors are sent again, after how long, when the
//! run gives up, which one is the context being full, and which one is a call the engine could not read.
//!
//! The policy is one function, [`next`], from the failure and what the request has used so far to a [`Next`]: the
//! clock, the jitter and the rule are passed in, so a table of cases tests it with no wait (R42).

use crate::engine::{EngineError, RetryAfter, ServerError};
use crate::events::RetryCause;
use crate::units::{Millis, UnixMillis};

use super::jitter::Jitter;

/// The retry rule for a refused attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retries {
    /// The wait before each retry when the server sent no `Retry-After`; its length is the number of retries a request
    /// gets, and no request is sent more than that many times again.
    pub after: Vec<Millis>,
    /// The longest a server's `Retry-After` is waited. A server that asks for more is not waited for: the request ends
    /// naming how long it asked.
    pub retry_after_cap: Millis,
    /// How far a scheduled wait moves either way, in thousandths of it: 200 puts it between 0.8 and 1.2 times the
    /// schedule. A server's own `Retry-After` is waited as it was written. A value over 1000 is 1000, since a wait cannot
    /// be negative.
    pub spread_permille: u16,
    /// How the engine names a call it could not read; `None` reads no error as one (the baseline classifier does
    /// not know the row, design §6.3), so such an error ends the run with its own name.
    pub unreadable: Option<UnreadableMark>,
}

/// PIN(2026-12-12): 5 retries, after 1 s, 2 s, 4 s, 8 s and 16 s; it was
/// 2 retries after 1 s and 4 s (design §6.3). The measured defect: a hosted model service answered a burst of requests
/// with 429 and a run ended at 0.5 s, while another harness retried five times and went on. The last wait doubles the one
/// before it: 31 s in all, 24.8 s to 37.2 s with the spread.
const AFTER_MS: [u64; 5] = [1_000, 2_000, 4_000, 8_000, 16_000];
/// PIN(2026-12-12): `Retry-After` waited up to 60 s, and a longer one ends the request;
/// it was waited up to 30 s and then cut to the cap, which waited for less than the server asked and then asked again.
const RETRY_AFTER_CAP_MS: u64 = 60_000;
/// PIN(2026-12-12): a scheduled wait moves up to 20 % either way, so runs refused together do not ask again together.
const SPREAD_PERMILLE: u16 = 200;

impl Default for Retries {
    /// Design §6.3: up to 5 retries, after 1, 2, 4, 8 and 16 s moved up to 20 % either way, or after `Retry-After` up to 60
    /// s; no unreadable mark.
    fn default() -> Self {
        Self {
            after: AFTER_MS.into_iter().map(Millis::new).collect(),
            retry_after_cap: Millis::new(RETRY_AFTER_CAP_MS),
            spread_permille: SPREAD_PERMILLE,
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

/// Whether the server has spoken in this run before the request that failed: a connection refused or reset after it did
/// is a server that went away, and one refused before it did is a server that is not there, which waiting does not
/// change. The value is moved by every outcome of every attempt ([`Earlier::after_error`], and the one function of a
/// finished request's [`super::turn::Sending`] in `attempts.rs`), never by the code that happens to read an answer
/// (a 503 proves the server was there).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Earlier {
    /// The server has said nothing in this run.
    NoAnswer,
    /// The server has said something in this run: an answer, a refusal in words, or the start of a stream.
    Answered,
}

impl Earlier {
    /// What this is after an attempt failed with `error`: a server that sent an HTTP answer, or a stream that began, has
    /// spoken; a connection that was not made, a first token that did not come and a cancel say nothing about it.
    pub(crate) fn after_error(self, error: &EngineError) -> Self {
        match error {
            EngineError::Http { .. }
            | EngineError::StreamError { .. }
            | EngineError::StreamCut { .. }
            | EngineError::StreamStalled { .. }
            | EngineError::Malformed { .. } => Self::Answered,
            EngineError::Connect { .. }
            | EngineError::FirstTokenTimeout { .. }
            | EngineError::Cancelled { .. } => self,
        }
    }
}

/// The `type`s and `code`s an `error` event in the stream carries when the server is loaded, not broken: the same word as
/// the HTTP statuses the run retries (429, 502, 503, 504, 529), and the two types hosted services give a rate limit and an
/// overload. `1305` is z.ai's "The service may be temporarily overloaded, please try again later".
// PIN(2026-12-13): design value, from a scripted overload frame (a z.ai-style `1305`) and the HTTP statuses of
// design §6.3's first row; no other provider's code list was read, so a code that is not here ends the run, as every
// in-stream error did before, and one line adds it.
const TRANSIENT_CODES: [&str; 6] = ["429", "502", "503", "504", "529", "1305"];
/// See [`TRANSIENT_CODES`].
const TRANSIENT_TYPES: [&str; 2] = ["rate_limit_error", "overloaded_error"];

/// Whether an `error` event inside a stream says the server is loaded for now: its `code` or its `type` is one the run
/// sends the request again for (design §6.3).
pub(crate) fn transient(error: &ServerError) -> bool {
    error
        .code
        .as_deref()
        .is_some_and(|code| TRANSIENT_CODES.contains(&code))
        || error
            .kind
            .as_deref()
            .is_some_and(|kind| TRANSIENT_TYPES.contains(&kind))
}

/// What one request has used of its retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tries {
    /// The retries made, so each retry's number is this plus one.
    pub(crate) retried: u32,
    /// The waits they took, summed.
    pub(crate) waited: Millis,
}

impl Tries {
    /// A request not yet sent again.
    pub(crate) const NONE: Self = Self {
        retried: 0,
        waited: Millis::new(0),
    };

    /// These tries and one retry more, after a wait of `after`.
    pub(crate) fn then(self, after: Millis) -> Self {
        Self {
            retried: self.retried.saturating_add(1),
            waited: Millis::new(self.waited.get().saturating_add(after.get())),
        }
    }
}

/// Why a request that is retried was retried no more: the end of the retry state (design §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaveUp {
    /// Every retry the rule allows was made, and the server still refused.
    Exhausted {
        /// The retries made.
        retries: u32,
        /// The waits they took, summed.
        waited: Millis,
    },
    /// The server asked to wait longer than the run waits, so the run did not wait.
    Asked {
        /// How long the server asked.
        asked: Millis,
        /// The longest the run waits ([`Retries::retry_after_cap`]).
        cap: Millis,
        /// The retries made before it asked.
        retries: u32,
        /// The waits they took, summed.
        waited: Millis,
    },
}

impl GaveUp {
    /// The retries made.
    #[must_use]
    pub const fn retries(self) -> u32 {
        match self {
            Self::Exhausted { retries, .. } | Self::Asked { retries, .. } => retries,
        }
    }

    /// The waits the retries took, summed.
    #[must_use]
    pub const fn waited(self) -> Millis {
        match self {
            Self::Exhausted { waited, .. } | Self::Asked { waited, .. } => waited,
        }
    }
}

/// What the run does with a failed attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Send it again after this wait.
    Retry {
        /// The wait.
        after: Millis,
        /// What refused the attempt.
        cause: RetryCause,
    },
    /// The attempt is one the run retries, and it retries no more: end the request with the refusal.
    GiveUp(GaveUp),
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

/// What to do after `error`, which `tries` have already been spent on, in a run that `earlier` says was answered or not,
/// at `now`.
///
/// A retry is for an attempt that failed for now and held nothing that ran: an `Http` 429 or 529 (the server limits its
/// clients) or 502, 503 or 504 (it failed for now), a `Connect` once the run has been answered, and a stream that began
/// and then failed in a way that names load ([`transient`]) or went silent ([`EngineError::StreamStalled`]). A stream's
/// retry sends the same request again: nothing the failed answer held has run, since a turn's calls run only from a
/// journaled answer (design §6.2). No other status and no other stream failure is retried. A retry waits the server's
/// `Retry-After`, in either of its forms, when it is no longer than the rule's cap, and a longer one is
/// [`GaveUp::Asked`]; with none it waits the rule's next wait moved by the jitter, and with no wait left it is
/// [`GaveUp::Exhausted`].
pub(crate) fn next(
    error: &EngineError,
    tries: Tries,
    earlier: Earlier,
    now: UnixMillis,
    jitter: &dyn Jitter,
    rule: &Retries,
) -> Next {
    let unreadable = |sent: &ServerError| {
        rule.unreadable
            .as_ref()
            .is_some_and(|mark| mark.marks(sent))
    };
    let (cause, hint) = match error {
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
            status: status @ (429 | 502..=504 | 529),
            retry_after,
            ..
        } => (RetryCause::Status(*status), *retry_after),
        EngineError::StreamError { error, .. } if transient(error) => (RetryCause::Stream, None),
        EngineError::StreamStalled { .. } => (RetryCause::Stream, None),
        EngineError::Connect { .. } => match earlier {
            Earlier::Answered => (RetryCause::Connect, None),
            Earlier::NoAnswer => return Next::Fail,
        },
        EngineError::Http { .. }
        | EngineError::StreamError { .. }
        | EngineError::StreamCut { .. }
        | EngineError::FirstTokenTimeout { .. }
        | EngineError::Cancelled { .. }
        | EngineError::Malformed { .. } => return Next::Fail,
    };
    let asked = hint.map(|hint| waited_for(hint, now));
    if let Some(asked) = asked.filter(|asked| *asked > rule.retry_after_cap) {
        return Next::GiveUp(GaveUp::Asked {
            asked,
            cap: rule.retry_after_cap,
            retries: tries.retried,
            waited: tries.waited,
        });
    }
    let scheduled = usize::try_from(tries.retried)
        .ok()
        .and_then(|made| rule.after.get(made));
    let Some(scheduled) = scheduled else {
        return Next::GiveUp(GaveUp::Exhausted {
            retries: tries.retried,
            waited: tries.waited,
        });
    };
    let after = asked.unwrap_or_else(|| spread(*scheduled, rule.spread_permille, jitter));
    Next::Retry { after, cause }
}

/// How long a `Retry-After` asks for at `now`: its delay, or the time from `now` to its date, none for a date that has
/// passed.
fn waited_for(hint: RetryAfter, now: UnixMillis) -> Millis {
    match hint {
        RetryAfter::Delay(delay) => delay,
        RetryAfter::At(at) => Millis::new(at.get().saturating_sub(now.get())),
    }
}

/// `scheduled` moved by the jitter's draw: between `1000 - permille` and `1000 + permille` thousandths of it.
fn spread(scheduled: Millis, permille: u16, jitter: &dyn Jitter) -> Millis {
    let permille = u32::from(permille.min(1_000));
    let span = permille.saturating_mul(2);
    // A seat that answers past its bound is read as its last number, so the factor stays inside the band.
    let draw = jitter.below(span.saturating_add(1)).min(span);
    let thousandths = 1_000_u32.saturating_sub(permille).saturating_add(draw);
    Millis::new(scheduled.get().saturating_mul(u64::from(thousandths)) / 1_000)
}

#[cfg(test)]
mod tests;
