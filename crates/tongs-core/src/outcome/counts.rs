use super::Reused;
use crate::units::Tokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageCounts {
    pub prompt: Tokens,
    pub cached: Option<Tokens>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingCounts {
    pub prompt_n: Tokens,
    pub cache_n: Tokens,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub usage: Option<UsageCounts>,
    pub timings: Option<TimingCounts>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CountsError {
    #[error(
        "counts_overflow: timings prompt_n {prompt_n} and cache_n {cache_n} do not add up within 64 bits — the server's \
         timings are corrupt; report it to the server's maintainers"
    )]
    Overflow { prompt_n: Tokens, cache_n: Tokens },
    #[error(
        "cached_above_prompt: the response reports {cached} reused of a {prompt} prompt — the server's counts are \
         corrupt; report it to the server's maintainers"
    )]
    CachedAbovePrompt { prompt: Tokens, cached: Tokens },
}

impl Counts {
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
            (
                Some(UsageCounts {
                    prompt,
                    cached: None,
                }),
                None,
            ) => return Ok(Reused::PromptOnly { prompt }),
            (None, None) => return Ok(Reused::NotReported),
        };
        if cached > prompt {
            return Err(CountsError::CachedAbovePrompt { prompt, cached });
        }
        Ok(Reused::Reported { prompt, cached })
    }
}
