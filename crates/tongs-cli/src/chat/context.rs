//! What the chat knows of the engine's context window, and what follows from it: the share the meter shows, when a
//! compaction is due on its own, and how long a summary may be (design §8).
//!
//! The window is a fact the file's engine entry names (`context`); no engine reports it on the wire the harness reads, so
//! it is never guessed. [`Context::Unknown`] is that fact missing: the meter shows the count alone, nothing compacts on
//! its own, and only `/compact` and the engine's own refusal (which names `/compact`) are left.
//!
//! # The default share
//!
//! Compacting on its own happens between turns, once the last request's prompt `P` is at least `p` percent of the
//! window `W`. The summary request that follows is the whole history (`P`, and the answer the turn ended with, `A`), then
//! the instruction (`I`, which is [`INSTRUCTION`](tongs_core::compaction::INSTRUCTION)'s length in bytes at most, as a token is at least a byte), and it may
//! answer with up to `L = W / 8` tokens ([`Context::limit`]). It fits when `P + A + I + L <= W`. At the line itself
//! `P = pW`, so the room left for `A` and for the prompt's growth past the line is `W - pW - I - L`. At `p = 75` that is
//! `W / 8 - I` tokens: at least `W / 16` once `W >= 16 I`, which is 8000 tokens for the instruction's 500 bytes (the test
//! `the_default_share_leaves_the_summary_request_its_room` holds that arithmetic). A window under that leaves less: its
//! file should name a lower `compact_at`. A turn that grows the prompt past `W - I - L` in one go
//! overflows the summary request itself: that compaction fails by name (`summary_too_long`) and the chat does not try again
//! on its own until a `/compact` has worked.

use tongs_core::units::Tokens;

use crate::config::CompactAt;

/// The share of the window a summary may use at most, as its divisor: `window / 8`.
// PIN(2026-12-11): design value; a summary of about 600 words is some 800 tokens, which an eighth of a window of 8192
// tokens or more holds, and it leaves the default share's reserve (a quarter) a second eighth for the answer and growth.
// A window under 6400 tokens cannot hold a summary of that size at an eighth: the engine names a longer one, or the
// summary is cut (`summary_cut`).
const SUMMARY_SHARE: u64 = 8;

/// A share of the window, in whole percent, 1 to 99: at least that much and compaction is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Percent(u8);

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
        compaction: Compaction,
    },
}

/// Whether the chat compacts on its own, for an engine whose window is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Compaction {
    /// Only `/compact` does.
    Manual,
    /// Between turns, once the last request's prompt reaches this share of the window.
    At(Percent),
}

impl Context {
    /// The context of an engine whose file entry names `window` tokens (or none) and says `at`. A share without a window
    /// has nothing to be a share of: the file refuses that, so here it is `Unknown`, which compacts on nothing.
    pub(crate) fn of(window: Option<u64>, at: CompactAt) -> Self {
        let Some(window) = window.filter(|window| *window > 0) else {
            return Self::Unknown;
        };
        let compaction = match at {
            CompactAt::Percent(percent) => Compaction::At(Percent(percent)),
            CompactAt::Off => Compaction::Manual,
        };
        Self::Known {
            window: Tokens::new(window),
            compaction,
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
    /// the file did not turn it off, and the prompt is at least the share of the window.
    pub(crate) fn due(self, prompt: Tokens) -> bool {
        match self {
            Self::Unknown
            | Self::Known {
                compaction: Compaction::Manual,
                ..
            } => false,
            Self::Known {
                window,
                compaction: Compaction::At(Percent(percent)),
            } => {
                // Wide, so a count from the wire cannot overflow it.
                u128::from(prompt.get()) * 100 >= u128::from(window.get()) * u128::from(percent)
            }
        }
    }
}

#[cfg(test)]
mod tests;
