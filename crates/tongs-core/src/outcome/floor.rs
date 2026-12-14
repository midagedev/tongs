use std::cmp::min;

use super::{Reused, Verdict};
use crate::digest::PrefixDigest;
use crate::facts::{Echo, EngineFacts, Grid, PastReasoning, ReuseModel, Tenancy};
use crate::projection::Projection;
use crate::units::Tokens;

pub trait Chain {
    fn digest_at(&self, len: u32) -> Option<PrefixDigest>;
}

impl Chain for Projection {
    fn digest_at(&self, len: u32) -> Option<PrefixDigest> {
        Projection::digest_at(self, usize::try_from(len).ok()?)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Digests<'a>(pub &'a [PrefixDigest]);

impl Chain for Digests<'_> {
    fn digest_at(&self, len: u32) -> Option<PrefixDigest> {
        self.0.get(usize::try_from(len).ok()?).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prior {
    pub digest: PrefixDigest,
    pub messages: u32,
    pub prompt: Option<Tokens>,
    pub reasoning_after_user: bool,
    pub users: u32,
}

#[derive(Clone, Copy)]
pub struct Series<'a> {
    pub request: &'a dyn Chain,
    pub messages: u32,
    pub users: u32,
    pub sent: &'a [Prior],
    pub held: &'a dyn Chain,
}

impl std::fmt::Debug for Series<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Series")
            .field("messages", &self.messages)
            .field("users", &self.users)
            .field("sent", &self.sent)
            .finish_non_exhaustive()
    }
}

fn less(a: Tokens, b: Tokens) -> Tokens {
    a.checked_sub(b).unwrap_or_default()
}

impl Series<'_> {
    fn qualifies(&self, prior: &Prior, echo: Echo) -> bool {
        let of_request = self.request.digest_at(prior.messages) == Some(prior.digest);
        let of_held = self.held.digest_at(prior.messages) == Some(prior.digest);
        let rerendered = echo.past_reasoning == PastReasoning::Dropped
            && prior.reasoning_after_user
            && self.users > prior.users;
        of_request && of_held && !rerendered
    }

    fn holds_answer(&self, last: &Prior) -> bool {
        let Some(len) = last.messages.checked_add(1) else {
            return false;
        };
        self.held
            .digest_at(len)
            .is_some_and(|answered| self.request.digest_at(len) == Some(answered))
    }
}

#[must_use]
pub fn floor(series: &Series<'_>, prompt: Tokens, reuse: ReuseModel, echo: Echo) -> Option<Tokens> {
    let last = series.sent.last()?;
    let whole_list = series.request.digest_at(series.messages);
    let mut shared: Option<Tokens> = None;
    for prior in series.sent {
        if !series.qualifies(prior, echo) {
            continue;
        }
        let repeat = prior.messages == series.messages && Some(prior.digest) == whole_list;
        let estimate = if repeat {
            Some(prompt)
        } else {
            prior.prompt.map(|reported| less(reported, echo.short_by))
        };
        shared = shared.max(estimate);
    }
    let c = shared?;
    let whole_ok = reuse == ReuseModel::Whole
        && series.qualifies(last, echo)
        && echo.short_by == Tokens::new(0)
        && series.holds_answer(last);
    Some(apply_model(c, prompt, reuse, whole_ok))
}

pub(crate) fn apply_model(c: Tokens, prompt: Tokens, reuse: ReuseModel, whole_ok: bool) -> Tokens {
    let below_last = less(prompt, Tokens::new(1));
    match reuse {
        ReuseModel::LiveAppend { slack } => min(c, less(prompt, slack.get())),
        ReuseModel::Checkpoints {
            grid: Grid::MessageStarts,
        } => min(c, below_last),
        ReuseModel::Checkpoints {
            grid: Grid::Doubling { first },
        } => doubling(first.get(), min(c, below_last)),
        ReuseModel::Whole => {
            if whole_ok {
                c
            } else {
                Tokens::new(0)
            }
        }
        ReuseModel::Granular { min: lowest, step } => {
            let reach = min(c, prompt);
            match reach.checked_sub(lowest) {
                None => Tokens::new(0),
                Some(above) => {
                    let step = step.get().get();
                    Tokens::new(lowest.get() + above.get() / step * step)
                }
            }
        }
    }
}

fn doubling(first: Tokens, limit: Tokens) -> Tokens {
    let mut best = Tokens::new(0);
    let mut point = first;
    while point <= limit {
        best = point;
        match point.checked_add(point) {
            Some(next) => point = next,
            None => break,
        }
    }
    best
}

#[must_use]
pub fn verdict(
    series: &Series<'_>,
    reused: Reused,
    cache_refused: Option<&str>,
    facts: &EngineFacts,
) -> Verdict {
    let Reused::Reported { prompt, cached } = reused else {
        return Verdict::NotReported;
    };
    let Some(reuse) = &facts.reuse else {
        return Verdict::NoFloor;
    };
    let Some(floor) = floor(series, prompt, reuse.value, facts.echo.value) else {
        return Verdict::NoFloor;
    };
    if cached >= floor {
        return Verdict::Met { floor, cached };
    }
    match (cache_refused, facts.tenancy.value) {
        (Some(why), _) => Verdict::Displaced {
            floor,
            cached,
            why: why.to_owned(),
        },
        (None, Tenancy::Shared) => Verdict::Unknown { floor, cached },
        (None, Tenancy::Exclusive) => Verdict::Missed { floor, cached },
    }
}
