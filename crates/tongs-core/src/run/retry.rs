use crate::engine::{EngineError, RetryAfter, ServerError, TooLong};
use crate::events::RetryCause;
use crate::units::{Millis, UnixMillis};

use super::deadline::Deadline;
use super::jitter::Jitter;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retries {
    pub after: Vec<Millis>,
    pub retry_after_cap: Millis,
    pub spread_permille: u16,
    pub unreadable: Option<UnreadableMark>,
    pub request_rate: RequestRate,
    pub cut_streams: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestRate {
    pub step: Millis,
    pub total: Millis,
}

impl Retries {
    // WHY: the compaction summary is optional work, so it keeps the schedule's five retries and gets no extension.
    pub(crate) fn summary(&self) -> Self {
        Self {
            request_rate: RequestRate {
                step: self.request_rate.step,
                total: Millis::new(0),
            },
            ..self.clone()
        }
    }
}

impl RequestRate {
    fn more(&self) -> u32 {
        if self.step.get() == 0 {
            return 0;
        }
        u32::try_from(self.total.get() / self.step.get()).unwrap_or(u32::MAX)
    }
}

// PIN(2026-12-12): 5 retries, after 1 s, 2 s, 4 s, 8 s and 16 s; it was
// 2 retries after 1 s and 4 s (design §6.3). The measured defect: a hosted model service answered a burst of requests
// with 429 and a run ended at 0.5 s, while another harness retried five times and went on. The last wait doubles the one
// before it: 31 s in all, 24.8 s to 37.2 s with the spread.
const AFTER_MS: [u64; 5] = [1_000, 2_000, 4_000, 8_000, 16_000];
// PIN(2026-12-16): a request-rate 429 gets 10 more retries after the five, each waiting a fixed step of 30 s: 300 s
// more and 331 s in all (265 s to 397 s with the spread). The issue's session got `429 Rate limit reached for requests`
// with the 5-hour quota at 6 % used, five retries over about 33 s ended the turn, and the same request worked a minute
// later; 300 s covers a one-minute provider window twice. The extra phase is bounded by time, not only by count: a
// `Retry-After` shorter than the step is no use there and the step is waited, so ten retries always wait at least 300 s
// (a server that says `Retry-After: 1` is not asked again every second and given up on after 15 s), and a longer one
// wins up to the cap. In the first five retries the hint wins as written, as before. The compaction summary keeps the
// five (`Retries::summary`).
// PIN(2026-12-17): under a time limit the step goes on past those ten while the wait and one step more fit in the time
// left. One request met 16 refusals over 324 s and its unattended run ended with 697 s of its limit left and nothing
// delivered [m: run events of one attempt, tongs 4174c548, hosted Qwen4-35B-A3B, Terminal-Bench, 2026-12-17]. The step
// kept back is for the answer: from the request to its first tool call or the next request took 30 s or less in 96.5 %
// of 6,738 [m: run events of that batch, 87 tasks x 3].
const REQUEST_RATE_STEP_MS: u64 = 30_000;
const REQUEST_RATE_TOTAL_MS: u64 = 300_000;
// PIN(2026-12-12): `Retry-After` waited up to 60 s, and a longer one ends the request;
// it was waited up to 30 s and then cut to the cap, which waited for less than the server asked and then asked again.
const RETRY_AFTER_CAP_MS: u64 = 60_000;
// PIN(2026-12-12): a scheduled wait moves up to 20 % either way, so runs refused together do not ask again together.
const SPREAD_PERMILLE: u16 = 200;
// PIN(2026-12-16): a 429 whose `error.code` or `error.type` is in this table says the quota or balance is spent, not a
// rate: retrying cannot help, so it ends `quota_spent`. Any other 429 body counts as a request-rate limit.
const SPENT: [&str; 4] = [
    // PIN(2026-12-16): z.ai, `error.code`: observed in a coding-plan 429 with the plan expired and no `Retry-After`:
    // `{"error":{"code":"1309","message":"Your GLM Coding Plan package has expired and is ..."}}`; the same code is
    // listed with HTTP 429 at https://docs.z.ai/api-reference/api-code (read 2026-12-16).
    "1309",
    // PIN(2026-12-19): z.ai, `error.code`, listed with HTTP 429: "Insufficient balance or no resource package. Please
    // recharge." (https://docs.z.ai/api-reference/api-code, read 2026-12-19) [u: no body observed].
    "1113",
    // PIN(2026-12-19): z.ai, `error.code`, listed with HTTP 429: "Your enterprise package has expired. Please contact
    // your enterprise administrator." (https://docs.z.ai/api-reference/api-code, read 2026-12-19) [u: no body
    // observed].
    "1314",
    // PIN(2026-12-16): OpenAI, `error.type`: "The broader `error.type` can still be `insufficient_quota`." (section
    // "API errors" of https://developers.openai.com/api/docs/guides/error-codes, read 2026-12-16). The same value is
    // matched in `error.code` too; the page does not say that field carries it.
    "insufficient_quota",
];
// PIN(2026-12-19): a 429 whose `error.code` is in this table says a usage limit of the plan is reached and resets at a
// time the message names, hours or days away: 331 s of request-rate retries cannot reach it, so it ends `quota_spent`
// at once, and the line says to run again after that time. The time is not read: no body with it was observed and the
// page does not give its format, so the message quoted in the line is what carries it. Each row is listed with HTTP 429
// at https://docs.z.ai/api-reference/api-code (read 2026-12-19) [u: no body observed].
const RESETS: [&str; 8] = [
    // PIN(2026-12-19): "Usage limit reached for `{number}` `{unit}`. Your limit will reset at `{next_flush_time}`". The
    // window is a placeholder, so that it is long is not shown [u].
    "1308",
    // PIN(2026-12-19): "Weekly/Monthly Limit Exhausted. Your limit will reset at `{next_flush_time}`"
    "1310",
    // PIN(2026-12-19): "Usage limit reached for the past 5 hours. Insufficient balance for extra usage. Resets at
    // `{next_flush_time}`."
    "1316",
    // PIN(2026-12-19): "Usage limit reached for the past 7 days. Insufficient balance for extra usage. Resets at
    // `{next_flush_time}`."
    "1317",
    // PIN(2026-12-19): "Usage limit reached for the past 5 hours. Extra usage is not available due to monthly spend
    // limit. Resets at `{next_flush_time}`." 1320 reads the same on the page.
    "1318",
    // PIN(2026-12-19): "Usage limit reached for the past 7 days. Extra usage is not available due to monthly spend
    // limit. Resets at `{next_flush_time}`." 1321 reads the same on the page.
    "1319", "1320", "1321",
];

impl Default for Retries {
    fn default() -> Self {
        Self {
            after: AFTER_MS.into_iter().map(Millis::new).collect(),
            retry_after_cap: Millis::new(RETRY_AFTER_CAP_MS),
            spread_permille: SPREAD_PERMILLE,
            unreadable: None,
            request_rate: RequestRate {
                step: Millis::new(REQUEST_RATE_STEP_MS),
                total: Millis::new(REQUEST_RATE_TOTAL_MS),
            },
            cut_streams: true,
        }
    }
}

fn names(error: &ServerError, table: &[&str]) -> bool {
    [error.code.as_deref(), error.kind.as_deref()]
        .into_iter()
        .flatten()
        .any(|said| table.contains(&said))
}

fn refused_with(error: &EngineError, table: &[&str]) -> bool {
    matches!(error, EngineError::Http { status: 429, error, .. } if names(error, table))
}

// WHY: both tables end the request at once; `resets` only changes the next step the failure names.
pub(crate) fn spent(error: &EngineError) -> bool {
    refused_with(error, &SPENT) || resets(error)
}

pub(crate) fn resets(error: &EngineError) -> bool {
    refused_with(error, &RESETS)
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
// design §6.3's first row, with the 520 to 524 and 530 of a Cloudflare proxy added 2026-12-26; no other provider's code list was read, so a code that is not here ends the run, as every
// in-stream error did before, and one line adds it.
const TRANSIENT_CODES: [&str; 12] = [
    "429", "502", "503", "504", "520", "521", "522", "523", "524", "529", "530", "1305",
];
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
    Retry {
        after: Millis,
        cause: RetryCause,
        of: u32,
    },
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
    deadline: Option<Deadline>,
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
        EngineError::Http { .. } if spent(error) => return Next::Fail,
        EngineError::Http {
            status: status @ (429 | 502..=504 | 520..=524 | 529 | 530),
            retry_after,
            ..
        } => (RetryCause::Status(*status), *retry_after),
        EngineError::StreamError { error, .. } if transient(error) => (RetryCause::Stream, None),
        EngineError::StreamStalled { .. } => (RetryCause::Stream, None),
        EngineError::StreamCut { partial } if rule.cut_streams && partial.finish.is_none() => {
            (RetryCause::Stream, None)
        }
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
    let base = u32::try_from(rule.after.len()).unwrap_or(u32::MAX);
    let more = match cause {
        RetryCause::Status(429) if !rule.after.is_empty() => rule.request_rate.more(),
        RetryCause::Status(_) | RetryCause::Connect | RetryCause::Stream => 0,
    };
    let bound = base.saturating_add(more);
    let left = deadline
        .filter(|_| more > 0)
        .map(|deadline| deadline.left(now));
    let asked = hint.map(|hint| waited_for(hint, now));
    if let Some(asked) = asked.filter(|asked| *asked > rule.retry_after_cap) {
        return Next::GiveUp(GaveUp::Asked {
            asked,
            cap: rule.retry_after_cap,
            retries: tries.retried,
            waited: tries.waited,
        });
    }
    let made = tries.retried;
    let scheduled = match usize::try_from(made)
        .ok()
        .and_then(|made| rule.after.get(made))
    {
        Some(wait) => Some((*wait, Pace::Schedule)),
        None => made
            .checked_sub(base)
            .filter(|extra| *extra < more || left.is_some())
            .map(|_| (rule.request_rate.step, Pace::RequestRate)),
    };
    let exhausted = Next::GiveUp(GaveUp::Exhausted {
        retries: tries.retried,
        waited: tries.waited,
    });
    let Some((scheduled, pace)) = scheduled else {
        return exhausted;
    };
    let after = match (asked, pace) {
        (Some(asked), Pace::Schedule) => asked,
        (Some(asked), Pace::RequestRate) if asked >= scheduled => asked,
        (Some(_) | None, _) => spread(scheduled, rule.spread_permille, jitter),
    };
    let of = match left.filter(|_| made >= bound) {
        None => bound,
        Some(left) => {
            let then = left.get().saturating_sub(after.get()).saturating_sub(1);
            match then.checked_div(rule.request_rate.step.get()) {
                None | Some(0) => return exhausted,
                Some(fit) => made.saturating_add(u32::try_from(fit).unwrap_or(u32::MAX)),
            }
        }
    };
    Next::Retry { after, cause, of }
}

#[derive(Clone, Copy)]
enum Pace {
    Schedule,
    RequestRate,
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
