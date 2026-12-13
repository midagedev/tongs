//! The floor and the verdict (design §4.3), as pure functions over what the journal holds.
//!
//! The floor is computed when request N's counts arrive (P: its prompt tokens):
//!
//! 1. **What the slot holds.** L is the last request this session sent to N's `EngineId`; the slot holds L's list and
//!    L's answer (for an off-path answer, what arrived of it, which is not counted as held: a later list that carries a
//!    stopped answer's text as a `cut` entry still extends L's list alone, since no count says the slot kept those tokens).
//! 2. **The shared estimate c.** A request R among L and the earlier ones to that `EngineId` *qualifies* when its list is
//!    a whole-message prefix both of N's list and of L's list plus L's answer (one digest comparison each). Under
//!    [`PastReasoning::Dropped`], an R whose list holds an assistant message with reasoning after its last user
//!    message qualifies only if N adds no user message after it. c is the largest `prompt − echo.short_by` of a
//!    qualifying R; an R whose list is N's whole list (an exact repeat) counts as P, whether or not it reported counts,
//!    since no answer of its is sent back; an R that reported no counts and is not an exact repeat gives no estimate.
//! 3. **The model.** `LiveAppend { slack }`: min(c, P − slack). `Checkpoints { MessageStarts }`: min(c, P − 1).
//!    `Checkpoints { Doubling { first } }`: the largest first·2ⁱ ≤ min(c, P − 1), else 0. `Whole`: c when L qualifies,
//!    `short_by` is 0 and N's list holds L's answer, else 0. `Granular { min, step }`: 0 when min(c, P) is under
//!    `min`, else `min + step·⌊(min(c, P) − min) ÷ step⌋`. Every subtraction stops at 0.
//!
//! The verdict: no counts is [`Verdict::NotReported`]; no `reuse` fact, or no qualifying request with an estimate, is
//! [`Verdict::NoFloor`]. Otherwise cached ≥ floor is [`Verdict::Met`]; below it, [`Verdict::Displaced`] when the
//! engine named a cause, else [`Verdict::Unknown`] under [`Tenancy::Shared`] and [`Verdict::Missed`] under
//! [`Tenancy::Exclusive`].

use std::cmp::min;

use super::{Reused, Verdict};
use crate::digest::PrefixDigest;
use crate::facts::{Echo, EngineFacts, Grid, PastReasoning, ReuseModel, Tenancy};
use crate::projection::Projection;
use crate::units::Tokens;

/// A message list as the floor reads it: the prefix digest after each whole-message prefix (design §3.2).
pub trait Chain {
    /// The digest of the list's first `len` messages (`len` 0 is `d₀`), or `None` past the list's end.
    fn digest_at(&self, len: u32) -> Option<PrefixDigest>;
}

impl Chain for Projection {
    fn digest_at(&self, len: u32) -> Option<PrefixDigest> {
        Projection::digest_at(self, usize::try_from(len).ok()?)
    }
}

/// A list given as its digests: element `i` is the digest after `i` messages, element 0 being `d₀`. For a host or
/// a test that keeps digests rather than a projection.
#[derive(Clone, Copy, Debug)]
pub struct Digests<'a>(pub &'a [PrefixDigest]);

impl Chain for Digests<'_> {
    fn digest_at(&self, len: u32) -> Option<PrefixDigest> {
        self.0.get(usize::try_from(len).ok()?).copied()
    }
}

/// One request this session sent, as its `assistant` or `partial` entry and its path hold it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prior {
    /// The request's prefix digest.
    pub digest: PrefixDigest,
    /// Its messages, the system message included.
    pub messages: u32,
    /// The prompt count its response reported, when it reported one.
    pub prompt: Option<Tokens>,
    /// Whether its list holds an assistant message with reasoning (sent back) after its last user message.
    pub reasoning_after_user: bool,
    /// The `user` entries on its path, the first `header` to its request's last entry.
    pub users: u32,
}

/// What request N's floor is computed from.
#[derive(Clone, Copy)]
pub struct Series<'a> {
    /// N's list.
    pub request: &'a dyn Chain,
    /// N's messages, the system message included.
    pub messages: u32,
    /// The `user` entries on N's path.
    pub users: u32,
    /// The requests this session sent to N's `EngineId` before N, oldest first: the last is L.
    pub sent: &'a [Prior],
    /// L's list followed by L's answer message when L's answer is on a path; L's list alone for an off-path answer
    /// (`partial`), whose text is not counted as held even where the next list carries it as a `cut` entry.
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

/// `a − b`, or 0 when `b` is larger.
fn less(a: Tokens, b: Tokens) -> Tokens {
    a.checked_sub(b).unwrap_or_default()
}

impl Series<'_> {
    /// Whether `prior`'s list is a whole-message prefix of N's and of L's list plus answer, and survives the echo.
    fn qualifies(&self, prior: &Prior, echo: Echo) -> bool {
        let of_request = self.request.digest_at(prior.messages) == Some(prior.digest);
        let of_held = self.held.digest_at(prior.messages) == Some(prior.digest);
        let rerendered = echo.past_reasoning == PastReasoning::Dropped
            && prior.reasoning_after_user
            && self.users > prior.users;
        of_request && of_held && !rerendered
    }

    /// Whether N's list holds L's answer: L's list plus answer is a whole-message prefix of N's.
    fn holds_answer(&self, last: &Prior) -> bool {
        let Some(len) = last.messages.checked_add(1) else {
            return false;
        };
        self.held
            .digest_at(len)
            .is_some_and(|answered| self.request.digest_at(len) == Some(answered))
    }
}

/// Request N's floor under `reuse`, given its prompt count `prompt` (design §4.3 steps 1–3), or `None` when no
/// request qualifies with an estimate.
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

/// Applies `reuse` to a qualifying shared estimate `c` and prompt size `prompt` (design §4.3 step 3).
/// `whole_ok` is whether `ReuseModel::Whole`'s extra condition (L qualifies with zero `short_by` and N holds L's
/// answer) holds.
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

/// The largest `first·2ⁱ` at most `limit`, or 0 when `first` is above it.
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

/// Request N's verdict (design §4.3): its counts `reused` beside the floor `facts` back, with the cause the engine
/// named for a shortfall (`cache_refused`, as sent).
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
