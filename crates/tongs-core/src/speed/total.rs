//! Totals over several requests: tokens over the sum of the time they took.
//!
//! A request's pace is its tokens and its rate, so the time it took is the tokens over the rate, and the total rate is
//! the sum of the tokens over the sum of the times: a long request weighs more than a short one, which an average of
//! rates would not say. The sums are integers (microseconds and tokens in 128 bits), so the same figures give the same
//! total on every machine (R42).

use super::{Decode, Pace, Prefill, Rate, Source, Speed};
use crate::units::{Millis, Tokens};

/// Work added up: the paces of the requests that had the figure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Sum {
    /// Nothing yet.
    #[default]
    Empty,
    /// One pace, kept as it was said: a run of one request shows that request's own figure, not a rate made from it again.
    One(Pace),
    /// Two or more: their tokens, and the time they took together.
    Many {
        /// The tokens of every pace.
        tokens: u128,
        /// The microseconds of every pace.
        micros: u128,
    },
}

impl Sum {
    /// This sum with `pace` in it.
    pub(super) fn add(self, pace: Pace) -> Self {
        match self {
            Self::Empty => Self::One(pace),
            Self::One(first) => Self::Many {
                tokens: u128::from(first.tokens.get())
                    .saturating_add(u128::from(pace.tokens.get())),
                micros: first.micros().saturating_add(pace.micros()),
            },
            Self::Many { tokens, micros } => Self::Many {
                tokens: tokens.saturating_add(u128::from(pace.tokens.get())),
                micros: micros.saturating_add(pace.micros()),
            },
        }
    }

    /// The total pace; `None` when nothing was added, or the total is no rate.
    pub(super) fn pace(self) -> Option<Pace> {
        match self {
            Self::Empty => None,
            Self::One(pace) => Some(pace),
            Self::Many { tokens, micros } => {
                let rate = Rate::over_sum(tokens, micros)?;
                // R4 reason: a total beyond 64 bits of tokens is not a count a model wrote; it is capped, and the rate
                // above was made from the exact sum.
                let counted = u64::try_from(tokens).unwrap_or(u64::MAX);
                Some(Pace {
                    tokens: Tokens::new(counted),
                    rate,
                })
            }
        }
    }
}

/// The decode figures of several requests, and whose they are: the clock's when any part was the clock's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DecodeSum {
    /// No request had a decode figure.
    #[default]
    Nothing,
    /// Every part was the server's.
    Server(Sum),
    /// At least one part was tongs' clock's.
    Clock(Sum),
}

impl DecodeSum {
    /// This total with one request's decode figure in it.
    fn add(self, decode: Decode) -> Self {
        let (source, sum) = match self {
            Self::Nothing => (decode.source(), Sum::Empty),
            Self::Server(sum) => (Source::Server.with(decode.source()), sum),
            Self::Clock(sum) => (Source::Clock, sum),
        };
        let sum = sum.add(decode.pace());
        match source {
            Source::Server => Self::Server(sum),
            Source::Clock => Self::Clock(sum),
        }
    }

    /// The total as one figure; `None` when no request had one.
    fn get(self) -> Option<Decode> {
        match self {
            Self::Nothing => None,
            Self::Server(sum) => sum.pace().map(Decode::Server),
            Self::Clock(sum) => sum.pace().map(Decode::Clock),
        }
    }
}

/// The speed of a run of requests: what a run's line and a session's card total.
///
/// - decode: the sum of the tokens over the sum of the decode time, of the requests that had a figure;
/// - prompt processing: the same over the requests whose server gave one;
/// - the first token: the **first** request's, as the person waited for it;
/// - the wall: the requests' walls added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    requests: u32,
    first_token: Option<Millis>,
    decode: DecodeSum,
    prompt: Sum,
    wall: Millis,
}

impl Totals {
    /// These totals with one more request in them.
    #[must_use]
    pub fn with(self, speed: &Speed) -> Self {
        Self {
            requests: self.requests.saturating_add(1),
            // The first request's own: a later one never replaces it, and a first one without a first token leaves none.
            first_token: if self.requests == 0 {
                speed.first_token
            } else {
                self.first_token
            },
            decode: match speed.decode {
                Some(decode) => self.decode.add(decode),
                None => self.decode,
            },
            prompt: match speed.prompt {
                Some(Prefill(pace)) => self.prompt.add(pace),
                None => self.prompt,
            },
            wall: Millis::new(self.wall.get().saturating_add(speed.wall.get())),
        }
    }

    /// How many requests are in the totals.
    #[must_use]
    pub const fn requests(&self) -> u32 {
        self.requests
    }

    /// The first request's wait for its first token.
    #[must_use]
    pub const fn first_token(&self) -> Option<Millis> {
        self.first_token
    }

    /// The decode total.
    #[must_use]
    pub fn decode(&self) -> Option<Decode> {
        self.decode.get()
    }

    /// The prompt processing total.
    #[must_use]
    pub fn prompt(&self) -> Option<Prefill> {
        self.prompt.pace().map(Prefill)
    }

    /// The walls added.
    #[must_use]
    pub const fn wall(&self) -> Millis {
        self.wall
    }
}
