mod ledger;
mod rate;
mod timing;
mod total;

use serde::{Deserialize, Serialize};

use crate::units::{Millis, Tokens};

pub use ledger::{Ledger, Requested, Summary};
pub(crate) use rate::Micros;
pub use rate::{Pace, Rate, RateError};
pub(crate) use timing::{Arrival, Observed, Timing};
pub use total::Totals;

// PIN(2026-12-12): design value: a rate over a few milliseconds is noise (a stream that arrives in one burst
// has a span near zero and an enormous "rate"), and 250 ms is a quarter of a second, the shortest span a person reads
// as a duration.
pub const CLOCK_DECODE_MIN: Millis = Millis::new(250);

// PIN(2026-12-12): design value: a captured llama-server tool-call turn writes 26 completion tokens and would print
// `54 tok/s`, a number that says how short the call was and not how fast the model is.
pub const DECODE_FLOOR: Tokens = Tokens::new(32);

// PIN(2026-12-12): design value: a prompt of a few tokens (a cache that kept nearly all of it) is read in a time that
// is mostly the request's own fixed cost.
pub const PROMPT_FLOOR: Tokens = Tokens::new(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Server,
    Clock,
}

impl Source {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Clock => "clock",
        }
    }

    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        match (self, other) {
            (Self::Server, Self::Server) => Self::Server,
            (Self::Server | Self::Clock, Self::Clock) | (Self::Clock, Self::Server) => Self::Clock,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Decode {
    Server(Pace),
    Clock(Pace),
}

impl Decode {
    #[must_use]
    pub const fn pace(self) -> Pace {
        match self {
            Self::Server(pace) | Self::Clock(pace) => pace,
        }
    }

    #[must_use]
    pub const fn source(self) -> Source {
        match self {
            Self::Server(_) => Source::Server,
            Self::Clock(_) => Source::Clock,
        }
    }

    #[must_use]
    pub const fn is_sample(self) -> bool {
        self.pace().tokens.get() < DECODE_FLOOR.get()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Prefill(pub Pace);

impl Prefill {
    #[must_use]
    pub const fn source(self) -> Source {
        Source::Server
    }

    #[must_use]
    pub const fn is_sample(self) -> bool {
        self.0.tokens.get() < PROMPT_FLOOR.get()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    pub prefill: Option<Prefill>,
    pub decode: Option<Pace>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token: Option<Millis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode: Option<Decode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Prefill>,
    pub wall: Millis,
}

impl Speed {
    pub(crate) fn of(told: Told, observed: Observed, completion: Option<Tokens>) -> Self {
        let decode = told
            .decode
            .map(Decode::Server)
            .or_else(|| clocked(observed, completion));
        Self {
            first_token: observed.first_token,
            decode,
            prompt: told.prefill,
            wall: observed.wall,
        }
    }
}

fn clocked(observed: Observed, completion: Option<Tokens>) -> Option<Decode> {
    let span = observed.span.filter(|span| *span >= CLOCK_DECODE_MIN)?;
    let tokens = completion.filter(|tokens| tokens.get() > 0)?;
    let rate = Rate::over(tokens, Micros::of_millis(span))?;
    Some(Decode::Clock(Pace { tokens, rate }))
}

#[cfg(test)]
mod tests;
