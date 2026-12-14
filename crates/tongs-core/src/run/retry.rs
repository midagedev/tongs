use crate::engine::{EngineError, RetryAfter, ServerError, TooLong};
use crate::events::RetryCause;
use crate::units::{Millis, UnixMillis};

use super::jitter::Jitter;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retries {
    pub after: Vec<Millis>,
    pub retry_after_cap: Millis,
    pub spread_permille: u16,
    pub unreadable: Option<UnreadableMark>,
}

// PIN(2026-12-12): 5 retries, after 1 s, 2 s, 4 s, 8 s and 16 s; it was
// 2 retries after 1 s and 4 s (design §6.3). The measured defect: a hosted model service answered a burst of requests
// with 429 and a run ended at 0.5 s, while another harness retried five times and went on. The last wait doubles the one
// before it: 31 s in all, 24.8 s to 37.2 s with the spread.
const AFTER_MS: [u64; 5] = [1_000, 2_000, 4_000, 8_000, 16_000];
// PIN(2026-12-12): `Retry-After` waited up to 60 s, and a longer one ends the request;
// it was waited up to 30 s and then cut to the cap, which waited for less than the server asked and then asked again.
const RETRY_AFTER_CAP_MS: u64 = 60_000;
// PIN(2026-12-12): a scheduled wait moves up to 20 % either way, so runs refused together do not ask again together.
const SPREAD_PERMILLE: u16 = 200;

impl Default for Retries {
    fn default() -> Self {
        Self {
            after: AFTER_MS.into_iter().map(Millis::new).collect(),
            retry_after_cap: Millis::new(RETRY_AFTER_CAP_MS),
            spread_permille: SPREAD_PERMILLE,
            unreadable: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableMark {
    pub kind: String,
    pub message_prefix: String,
}

impl UnreadableMark {
    #[must_use]
    pub fn bloomery() -> Self {
        Self {
            kind: "server_error".to_owned(),
            message_prefix: "tool-call markup:".to_owned(),
        }
    }

    fn marks(&self, error: &ServerError) -> bool {
        error.kind.as_deref() == Some(self.kind.as_str())
            && error.message.starts_with(&self.message_prefix)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Earlier {
    NoAnswer,
    Answered,
}

impl Earlier {
    pub(crate) fn after_error(self, error: &EngineError) -> Self {
        match error {
            EngineError::Http { .. }
            | EngineError::ContextFull(_)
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

// PIN(2026-12-13): design value, from a scripted overload frame (a z.ai-style `1305`) and the HTTP statuses of
// design §6.3's first row; no other provider's code list was read, so a code that is not here ends the run, as every
// in-stream error did before, and one line adds it.
const TRANSIENT_CODES: [&str; 6] = ["429", "502", "503", "504", "529", "1305"];
const TRANSIENT_TYPES: [&str; 2] = ["rate_limit_error", "overloaded_error"];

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tries {
    pub(crate) retried: u32,
    pub(crate) waited: Millis,
}

impl Tries {
    pub(crate) const NONE: Self = Self {
        retried: 0,
        waited: Millis::new(0),
    };

    pub(crate) fn then(self, after: Millis) -> Self {
        Self {
            retried: self.retried.saturating_add(1),
            waited: Millis::new(self.waited.get().saturating_add(after.get())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaveUp {
    Exhausted {
        retries: u32,
        waited: Millis,
    },
    Asked {
        asked: Millis,
        cap: Millis,
        retries: u32,
        waited: Millis,
    },
}

impl GaveUp {
    #[must_use]
    pub const fn retries(self) -> u32 {
        match self {
            Self::Exhausted { retries, .. } | Self::Asked { retries, .. } => retries,
        }
    }

    #[must_use]
    pub const fn waited(self) -> Millis {
        match self {
            Self::Exhausted { waited, .. } | Self::Asked { waited, .. } => waited,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    Retry { after: Millis, cause: RetryCause },
    GiveUp(GaveUp),
    ContextFull(TooLong),
    Unreadable(ServerError),
    Fail,
}

const CONTEXT_FULL: &str = "exceed_context_size_error";

const SERVER_ERROR: u16 = 500;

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
        EngineError::ContextFull(too_long) => return Next::ContextFull(too_long.clone()),
        EngineError::Http { status, error, .. }
            if *status == 400 && error.kind.as_deref() == Some(CONTEXT_FULL) =>
        {
            return Next::ContextFull(TooLong {
                error: error.clone(),
                request: None,
                window: None,
            });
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

fn waited_for(hint: RetryAfter, now: UnixMillis) -> Millis {
    match hint {
        RetryAfter::Delay(delay) => delay,
        RetryAfter::At(at) => Millis::new(at.get().saturating_sub(now.get())),
    }
}

fn spread(scheduled: Millis, permille: u16, jitter: &dyn Jitter) -> Millis {
    let permille = u32::from(permille.min(1_000));
    let span = permille.saturating_mul(2);
    let draw = jitter.below(span.saturating_add(1)).min(span);
    let thousandths = 1_000_u32.saturating_sub(permille).saturating_add(draw);
    Millis::new(scheduled.get().saturating_mul(u64::from(thousandths)) / 1_000)
}

#[cfg(test)]
mod tests;
