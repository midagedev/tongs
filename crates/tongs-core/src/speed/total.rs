use super::{Decode, Pace, Prefill, Rate, Source, Speed};
use crate::units::{Millis, Tokens};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Sum {
    #[default]
    Empty,
    One(Pace),
    Many {
        tokens: u128,
        micros: u128,
    },
}

impl Sum {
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

    pub(super) fn pace(self) -> Option<Pace> {
        match self {
            Self::Empty => None,
            Self::One(pace) => Some(pace),
            Self::Many { tokens, micros } => {
                let rate = Rate::over_sum(tokens, micros)?;
                // WHY: a total beyond 64 bits of tokens is not a count a model wrote; it is capped, and the rate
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DecodeSum {
    #[default]
    Nothing,
    Server(Sum),
    Clock(Sum),
}

impl DecodeSum {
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

    fn get(self) -> Option<Decode> {
        match self {
            Self::Nothing => None,
            Self::Server(sum) => sum.pace().map(Decode::Server),
            Self::Clock(sum) => sum.pace().map(Decode::Clock),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    requests: u32,
    first_token: Option<Millis>,
    decode: DecodeSum,
    prompt: Sum,
    wall: Millis,
}

impl Totals {
    #[must_use]
    pub fn with(self, speed: &Speed) -> Self {
        Self {
            requests: self.requests.saturating_add(1),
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

    #[must_use]
    pub const fn requests(&self) -> u32 {
        self.requests
    }

    #[must_use]
    pub const fn first_token(&self) -> Option<Millis> {
        self.first_token
    }

    #[must_use]
    pub fn decode(&self) -> Option<Decode> {
        self.decode.get()
    }

    #[must_use]
    pub fn prompt(&self) -> Option<Prefill> {
        self.prompt.pace().map(Prefill)
    }

    #[must_use]
    pub const fn wall(&self) -> Millis {
        self.wall
    }
}
