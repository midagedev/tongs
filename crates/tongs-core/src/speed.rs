//! Speed (design §4.4): what one model request measured of the engine, each figure with its source named in its type.
//!
//! Three figures a request has, and a person tuning an engine reads on every turn:
//!
//! - **decode**, tokens a second the model wrote at ([`Decode`]);
//! - **prompt processing**, tokens a second the engine read the prompt at, over the tokens it computed and not the ones
//!   it reused ([`Prefill`]);
//! - **first token**, the wait from the request sent to the first delta of any kind ([`Speed::first_token`]).
//!
//! # Sources
//!
//! A figure is the **server's** when the engine said it (`timings` in the last chunk: bloomery and llama-server send
//! `prompt_n`, `prompt_ms`, `prompt_per_second`, `predicted_n`, `predicted_ms`, `predicted_per_second`), or the
//! **clock's** when tongs measured it on its own clock seat, network and queueing included. The source is the variant,
//! never a flag beside a number.
//!
//! - The first token is always the clock's: the request was sent, then a delta came.
//! - Decode is the server's when the server gave it, else the clock's: the completion tokens `usage` counted over the
//!   span from the first delta to the last, and only when that span is at least [`CLOCK_DECODE_MIN`] (a rate over a few
//!   milliseconds is noise, so it is absent).
//! - Prompt processing has no clock form: the wait before the first token mixes queueing, the network and the prefill, so
//!   no clock reading of it is honest. A server that gives no timing gives no figure, and it is absent, never zero.
//!
//! A figure that was not measured is absent (`None`), and is shown as nothing.
//!
//! # Totals
//!
//! A run of several requests, and a session, show totals ([`Totals`], [`Ledger`]): tokens over the sum of the time they
//! took, so a long request weighs more than a short one. Totals cover the requests that have the figure.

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

/// The shortest span from the first delta to the last that a clock-measured decode rate is read over.
// PIN(2026-12-12): design value: a rate over a few milliseconds is noise (a stream that arrives in one burst
// has a span near zero and an enormous "rate"), and 250 ms is a quarter of a second, the shortest span a person reads
// as a duration.
pub const CLOCK_DECODE_MIN: Millis = Millis::new(250);

/// The fewest completion tokens a decode rate is over before it is a rate: under it the figure is a sample.
// PIN(2026-12-12): design value: a captured llama-server tool-call turn writes 26 completion tokens and would print
// `54 tok/s`, a number that says how short the call was and not how fast the model is.
pub const DECODE_FLOOR: Tokens = Tokens::new(32);

/// The fewest computed prompt tokens a prompt processing rate is over before it is a rate: under it the figure is a
/// sample.
// PIN(2026-12-12): design value: a prompt of a few tokens (a cache that kept nearly all of it) is read in a time that
// is mostly the request's own fixed cost.
pub const PROMPT_FLOOR: Tokens = Tokens::new(100);

/// Where a figure came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// The engine said it.
    Server,
    /// tongs measured it on its own clock, network included.
    Clock,
}

impl Source {
    /// The word `--json` and the journal's docs use: `server` or `clock`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Clock => "clock",
        }
    }

    /// The source of a figure made from figures of both: the clock's if any part was the clock's, since the whole then
    /// includes what tongs measured itself.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        match (self, other) {
            (Self::Server, Self::Server) => Self::Server,
            (Self::Server | Self::Clock, Self::Clock) | (Self::Clock, Self::Server) => Self::Clock,
        }
    }
}

/// The rate a request's completion tokens were written at, and who said it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Decode {
    /// The engine's own figure (`predicted_per_second`, else `predicted_n` over `predicted_ms`).
    Server(Pace),
    /// The completion tokens over the span from the first delta to the last, on tongs' clock.
    Clock(Pace),
}

impl Decode {
    /// The pace, whoever said it.
    #[must_use]
    pub const fn pace(self) -> Pace {
        match self {
            Self::Server(pace) | Self::Clock(pace) => pace,
        }
    }

    /// Who said it.
    #[must_use]
    pub const fn source(self) -> Source {
        match self {
            Self::Server(_) => Source::Server,
            Self::Clock(_) => Source::Clock,
        }
    }

    /// Whether the rate is over fewer tokens than [`DECODE_FLOOR`]: a sample, which the end-of-turn line leaves out and
    /// `/stats` and `--json` mark. A total is judged on its sum, so this is asked of the total, not of its parts.
    #[must_use]
    pub const fn is_sample(self) -> bool {
        self.pace().tokens.get() < DECODE_FLOOR.get()
    }
}

/// The rate the engine read the prompt at, over the tokens it computed (`prompt_n`, not the tokens it reused). Always the
/// server's: prompt processing has no clock form (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Prefill(pub Pace);

impl Prefill {
    /// Who said it: always the server, since prompt processing has no clock form.
    #[must_use]
    pub const fn source(self) -> Source {
        Source::Server
    }

    /// Whether the rate is over fewer tokens than [`PROMPT_FLOOR`]: a sample (see [`Decode::is_sample`]).
    #[must_use]
    pub const fn is_sample(self) -> bool {
        self.0.tokens.get() < PROMPT_FLOOR.get()
    }
}

/// What the engine said of its own speed in a response: the server's figures, read once where the adapter reads the
/// response. Each is absent when the server gave none, or gave one that is no measurement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    /// The prompt tokens it computed, and the rate it computed them at.
    pub prefill: Option<Prefill>,
    /// The tokens it wrote, and the rate it wrote them at.
    pub decode: Option<Pace>,
}

/// What one answered model request measured of the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speed {
    /// From the request sent to the first delta, on tongs' clock; absent when the answer came with no delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token: Option<Millis>,
    /// The decode rate, when one was measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode: Option<Decode>,
    /// The prompt processing rate, when the server gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Prefill>,
    /// From the request sent to the answer whole, on tongs' clock.
    pub wall: Millis,
}

impl Speed {
    /// What a request measured: the server's figures (`told`), what tongs' clock saw (`observed`) and the completion
    /// tokens `usage` counted.
    pub(crate) fn of(told: Told, observed: Observed, completion: Option<Tokens>) -> Self {
        // The server's decode figure wins, and a request it gave none for is measured on the clock when its span is long
        // enough: the source is named in the variant, so no reader mistakes the one for the other.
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

/// The decode figure tongs' clock gives: the completion tokens over the span from the first delta to the last, when
/// both are known and the span is at least [`CLOCK_DECODE_MIN`].
fn clocked(observed: Observed, completion: Option<Tokens>) -> Option<Decode> {
    let span = observed.span.filter(|span| *span >= CLOCK_DECODE_MIN)?;
    let tokens = completion.filter(|tokens| tokens.get() > 0)?;
    let rate = Rate::over(tokens, Micros::of_millis(span))?;
    Some(Decode::Clock(Pace { tokens, rate }))
}

#[cfg(test)]
mod tests;
