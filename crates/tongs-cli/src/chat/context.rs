//! What the chat knows of the engine's context window, and what follows from it: the share the meter shows, when a
//! compaction is due on its own, and how long a summary may be (design §8).
//!
//! The window is a fact the file's engine entry names (`context`); no engine reports it on the wire the harness reads, so
//! it is never guessed. [`Context::Unknown`] is that fact missing: the meter shows the count alone, nothing compacts on
//! its own, and only `/compact` and the engine's own refusal (which names `/compact`) are left.
//!
//! # The policy
//!
//! Whether the chat compacts on its own, and where that stands, is one value: [`Policy`]. `Off` is the file's `"off"`;
//! `Armed` compacts at the share; `Stopped` is an armed policy an automatic compaction put out. What puts it out and
//! what leaves it armed is the table in `controller::job` (`Unworked`): the policy is changed in one place, a compaction run's
//! end, and a new session arms it again.
//!
//! # The default share
//!
//! Compacting on its own happens between turns, once the last request's prompt `P` is at least `p` percent of the
//! window `W`. The summary request that follows is the history before the turn it keeps, which is at most the whole
//! history (`P`, and the answer the turn ended with, `A`), then the instruction (`I`, which is
//! [`INSTRUCTION`](tongs_core::compaction::INSTRUCTION)'s length in bytes at most, as a token is at least a byte), and it
//! may answer with up to `L = W / 8` tokens ([`Context::limit`]). It fits when `P + A + I + L <= W`. At the line itself
//! `P = pW`, so the room left for `A` and for the prompt's growth past the line is `W - pW - I - L`. At `p = 75` that is
//! `W / 8 - I` tokens: at least `W / 16` once `W >= 16 I`, which is 9904 tokens for the instruction's 619 bytes (the test
//! `the_default_share_leaves_the_summary_request_its_room` holds that arithmetic and the re-pin that follows from a
//! change of the instruction's length). A window under that leaves less: its file should name a lower `compact_at`. The
//! kept turn is not in the request, so a turn that is large on its own does not make it too long; one that grows the
//! history before it past `W - I - L` in one go overflows the summary request itself: that compaction fails by name
//! (`summary_too_long`) and the chat does not try again on its own until a `/compact` has worked.

use tongs_core::units::Tokens;

use crate::config::{CompactAt, Percent};

/// The share of the window a summary may use at most, as its divisor: `window / 8`.
// PIN(2026-12-11): design value; a summary of about 600 words is some 800 tokens, which an eighth of a window of 8192
// tokens or more holds, and it leaves the default share's reserve (a quarter) a second eighth for the answer and growth.
// A window under 6400 tokens cannot hold a summary of that size at an eighth: the engine names a longer one, or the
// summary is cut (`summary_cut`).
const SUMMARY_SHARE: u64 = 8;

/// What the chat knows of the engine's context window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Context {
    /// The file names no window for the engine: no share, no compaction of its own, no bound on the summary's length
    /// but the session's own.
    Unknown,
    /// The file names the window, and says whether the chat compacts on its own.
    Known {
        /// The window in tokens.
        window: Tokens,
        /// Whether it compacts on its own, and at what share.
        policy: Policy,
    },
}

/// Whether the chat compacts on its own, for an engine whose window is known, and where that stands.
///
/// ```text
///   Off                      (the file said "off": no transition leaves it)
///   Armed(share) ── an automatic compaction the engine answered unusably, or the person stopped ──▶ Stopped(share)
///   Stopped(share) ── a compaction that worked, or a new session ──▶ Armed(share)
/// ```
///
/// An automatic compaction that never got an answer, or that had nothing before the kept turn to summarize, leaves
/// `Armed` as it is: the next turn's end asks again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Policy {
    /// Only `/compact` does.
    Off,
    /// Between turns, once the last request's prompt reaches this share of the window.
    Armed(Percent),
    /// The last automatic compaction did not give a summary the chat can use, and asking again would get the same
    /// answer: only `/compact` compacts until a compaction has worked.
    Stopped(Percent),
}

impl Policy {
    /// The policy the file's `compact_at` says, armed.
    const fn of(at: CompactAt) -> Self {
        match at {
            CompactAt::Percent(share) => Self::Armed(share),
            CompactAt::Off => Self::Off,
        }
    }

    /// The policy after an automatic compaction it cannot repeat: stopped. `Off` stays off.
    const fn stopped(self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::Armed(share) | Self::Stopped(share) => Self::Stopped(share),
        }
    }

    /// The policy after a compaction that worked, or in a new session: armed. `Off` stays off.
    const fn armed(self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::Armed(share) | Self::Stopped(share) => Self::Armed(share),
        }
    }
}

impl Context {
    /// The context of an engine whose file entry names `window` tokens (or none) and says `at`. A share without a window
    /// has nothing to be a share of: the file refuses that, so here it is `Unknown`, which compacts on nothing.
    pub(crate) fn of(window: Option<u64>, at: CompactAt) -> Self {
        let Some(window) = window.filter(|window| *window > 0) else {
            return Self::Unknown;
        };
        Self::Known {
            window: Tokens::new(window),
            policy: Policy::of(at),
        }
    }

    /// The window, when it is named.
    pub(crate) const fn window(self) -> Option<Tokens> {
        match self {
            Self::Unknown => None,
            Self::Known { window, .. } => Some(window),
        }
    }

    /// How many tokens a summary may take at most: an eighth of the window, at least one. `None` when the window is
    /// unknown: the session's own bound is all there is.
    pub(crate) fn limit(self) -> Option<Tokens> {
        self.window()
            .map(|window| Tokens::new((window.get() / SUMMARY_SHARE).max(1)))
    }

    /// Whether the last request's `prompt` (as the engine counted it) calls for a compaction now: the window is known,
    /// the policy is armed, and the prompt is at least the share of the window.
    pub(crate) fn due(self, prompt: Tokens) -> bool {
        match self {
            Self::Unknown
            | Self::Known {
                policy: Policy::Off | Policy::Stopped(_),
                ..
            } => false,
            Self::Known {
                window,
                policy: Policy::Armed(share),
            } => {
                // Wide, so a count from the wire cannot overflow it.
                u128::from(prompt.get()) * 100 >= u128::from(window.get()) * u128::from(share.get())
            }
        }
    }

    /// This context with its policy stopped (see [`Policy`]).
    pub(crate) const fn stopped(self) -> Self {
        match self {
            Self::Unknown => Self::Unknown,
            Self::Known { window, policy } => Self::Known {
                window,
                policy: policy.stopped(),
            },
        }
    }

    /// This context with its policy armed (see [`Policy`]).
    pub(crate) const fn armed(self) -> Self {
        match self {
            Self::Unknown => Self::Unknown,
            Self::Known { window, policy } => Self::Known {
                window,
                policy: policy.armed(),
            },
        }
    }
}

#[cfg(test)]
mod tests;
