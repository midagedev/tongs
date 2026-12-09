//! The three modes a response reports its counts in (design §4.1, "Reading the answer"): `usage` with
//! `prompt_tokens_details.cached_tokens`; without them, the last chunk's `timings` (`prompt_n` computed, `cache_n`
//! reused; bloomery and llama-server the same); or neither. [`Counts::reused`] reads one [`Reused`] from whichever came,
//! so the floor and the verdict see one shape.

use super::Reused;
use crate::units::Tokens;

/// `usage`'s prompt counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageCounts {
    /// `prompt_tokens`.
    pub prompt: Tokens,
    /// `prompt_tokens_details.cached_tokens`, when the server sent it.
    pub cached: Option<Tokens>,
}

/// `timings`' prompt counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingCounts {
    /// `prompt_n`: the prompt tokens computed.
    pub prompt_n: Tokens,
    /// `cache_n`: the prompt tokens reused.
    pub cache_n: Tokens,
}

/// The counts a response carried, as an adapter read them: `usage`, `timings`, both or neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// `usage`, when it came.
    pub usage: Option<UsageCounts>,
    /// The last chunk's `timings`, when they came.
    pub timings: Option<TimingCounts>,
}

/// Counts no reading makes sense of.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CountsError {
    /// `prompt_n + cache_n` does not fit in a count.
    #[error(
        "counts_overflow: timings prompt_n {prompt_n} and cache_n {cache_n} do not add up within 64 bits — the server's \
         timings are corrupt; report it to the server's maintainers"
    )]
    Overflow {
        /// `prompt_n`.
        prompt_n: Tokens,
        /// `cache_n`.
        cache_n: Tokens,
    },
    /// More tokens reused than the prompt holds.
    #[error(
        "cached_above_prompt: the response reports {cached} reused of a {prompt} prompt — the server's counts are \
         corrupt; report it to the server's maintainers"
    )]
    CachedAbovePrompt {
        /// The prompt count read.
        prompt: Tokens,
        /// The reused count read.
        cached: Tokens,
    },
}

impl Counts {
    /// The prompt counts, from `usage` when it holds both, else from `timings` (prompt `prompt_n + cache_n`, cached
    /// `cache_n`), else [`Reused::NotReported`]. A `usage` without `cached_tokens` and no `timings` reports nothing:
    /// a missing reuse count is not read as zero.
    ///
    /// # Errors
    ///
    /// [`CountsError::Overflow`] when the timings do not add up in 64 bits; [`CountsError::CachedAbovePrompt`] when
    /// the counts read claim more reused than the prompt holds.
    pub fn reused(&self) -> Result<Reused, CountsError> {
        let (prompt, cached) = match (self.usage, self.timings) {
            (
                Some(UsageCounts {
                    prompt,
                    cached: Some(cached),
                }),
                _,
            ) => (prompt, cached),
            (_, Some(TimingCounts { prompt_n, cache_n })) => {
                let prompt = prompt_n
                    .checked_add(cache_n)
                    .ok_or(CountsError::Overflow { prompt_n, cache_n })?;
                (prompt, cache_n)
            }
            (Some(UsageCounts { cached: None, .. }) | None, None) => {
                return Ok(Reused::NotReported);
            }
        };
        if cached > prompt {
            return Err(CountsError::CachedAbovePrompt { prompt, cached });
        }
        Ok(Reused::Reported { prompt, cached })
    }
}
