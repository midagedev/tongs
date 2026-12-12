//! A rate, and the work it was measured over.
//!
//! A [`Rate`] is an integer number of thousandths of a token a second, above zero. Integers because a rate is compared,
//! stored and summed: it is `Eq` and `Hash`, never `NaN`, and the same journal gives the same sums on every machine (R42).
//! A `f64` appears at two edges only: where a server's own figure is read (the wire client) and where a rate is written
//! as a JSON number ([`Rate::per_second`]).

use std::num::NonZeroU64;

use serde::{Deserialize, Serialize};

use crate::units::{Millis, Tokens};

/// Thousandths of a token in a token.
const MILLI: u128 = 1_000;

/// Microseconds in a second.
const MICROS_PER_SECOND: u128 = 1_000_000;

/// Microseconds in a millisecond.
const MICROS_PER_MILLI: u64 = 1_000;

/// The largest rate, in thousandths of a token a second: 2^53, so [`Rate::per_second`] is exact in a `f64`.
// PIN(2026-12-12): design value (a rate is an integer of thousandths): no engine comes near 9 × 10^12 tokens
// a second, so a larger figure is a corrupt one and is refused by name rather than rounded.
pub(crate) const MAX_MILLI: u64 = 1 << 53;

/// A rate in tokens a second, kept as an integer number of thousandths of a token, and never zero: a rate over no
/// tokens or no time is no measurement, and is absent (the project's first rule: never a number that was not measured).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct Rate(NonZeroU64);

/// A figure that is no rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RateError {
    /// Zero thousandths of a token a second.
    #[error(
        "rate_zero: a rate of zero is no measurement — a rate is written only where tokens were counted over a span of time"
    )]
    Zero,
    /// More than 2^53 thousandths of a token a second.
    #[error(
        "rate_too_large: {milli} thousandths of a token a second is above the largest this format holds ({MAX_MILLI}) — the line is damaged"
    )]
    TooLarge {
        /// The figure read.
        milli: u64,
    },
}

impl TryFrom<u64> for Rate {
    type Error = RateError;

    fn try_from(milli: u64) -> Result<Self, RateError> {
        if milli > MAX_MILLI {
            return Err(RateError::TooLarge { milli });
        }
        NonZeroU64::new(milli).map(Self).ok_or(RateError::Zero)
    }
}

impl From<Rate> for u64 {
    fn from(rate: Rate) -> u64 {
        rate.0.get()
    }
}

impl Rate {
    /// The rate in thousandths of a token a second.
    #[must_use]
    pub const fn milli(self) -> u64 {
        self.0.get()
    }

    /// The rate in tokens a second, as a number for JSON. Exact: the rate is at most 2^53 thousandths, which a `f64` holds.
    #[must_use]
    pub fn per_second(self) -> f64 {
        milli_to_f64(self.milli()) / 1_000.0
    }

    /// The rate of `tokens` over `took`, rounded to the nearest thousandth; `None` for no tokens, no time, or a figure
    /// that rounds to zero or is above [`MAX_MILLI`].
    #[must_use]
    pub(crate) fn over(tokens: Tokens, took: Micros) -> Option<Self> {
        let took = u128::from(took.get());
        if took == 0 {
            return None;
        }
        let milli = u128::from(tokens.get())
            .saturating_mul(MILLI)
            .saturating_mul(MICROS_PER_SECOND)
            .saturating_add(took / 2)
            / took;
        // R4 reason: a figure that is zero or too large is no rate, and that is what `None` says.
        u64::try_from(milli)
            .ok()
            .and_then(|milli| Self::try_from(milli).ok())
    }

    /// The rate of `tokens` over `total_micros`, when the span is the sum of many.
    #[must_use]
    pub(super) fn over_sum(tokens: u128, total_micros: u128) -> Option<Self> {
        if total_micros == 0 {
            return None;
        }
        let milli = tokens
            .saturating_mul(MILLI)
            .saturating_mul(MICROS_PER_SECOND)
            .saturating_add(total_micros / 2)
            / total_micros;
        // R4 reason: as in `over`.
        u64::try_from(milli)
            .ok()
            .and_then(|milli| Self::try_from(milli).ok())
    }
}

/// A figure of thousandths as a `f64`.
#[expect(
    clippy::cast_precision_loss,
    reason = "a rate is at most 2^53 thousandths (MAX_MILLI), which a f64 holds exactly"
)]
fn milli_to_f64(milli: u64) -> f64 {
    milli as f64
}

/// A span of time in whole microseconds: the unit a server's own figure is read in (`prompt_ms` carries three decimals).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Micros(u64);

impl Micros {
    /// `count` microseconds.
    pub(crate) const fn new(count: u64) -> Self {
        Self(count)
    }

    /// The span of `millis`, saturating.
    pub(crate) const fn of_millis(millis: Millis) -> Self {
        Self(millis.get().saturating_mul(MICROS_PER_MILLI))
    }

    /// The count.
    pub(crate) const fn get(self) -> u64 {
        self.0
    }
}

/// Tokens counted, and the rate they went at: the figure of one phase of one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pace {
    /// The tokens the rate is over.
    pub tokens: Tokens,
    /// How fast they went, in thousandths of a token a second.
    #[serde(rename = "milli_per_second")]
    pub rate: Rate,
}

impl Pace {
    /// The pace of one phase as a server says it: its own rate when it gave one (`*_per_second`), else the tokens over
    /// the time it gave (`*_ms`); `None` when it counted no tokens, or gave neither figure, or a figure that is no rate
    /// (zero, as a server that did no work writes it).
    #[must_use]
    pub(crate) fn reported(
        tokens: Option<Tokens>,
        took: Option<Micros>,
        milli_per_second: Option<u64>,
    ) -> Option<Self> {
        let tokens = tokens.filter(|tokens| tokens.get() > 0)?;
        // The server's own rate wins when it is a rate; one that is zero or too large is no rate, and the time it gave
        // is read instead (a figure that is no measurement is absent, so the next source is the only one left).
        let own = milli_per_second.and_then(|milli| Rate::try_from(milli).ok());
        let rate = own.or_else(|| took.and_then(|took| Rate::over(tokens, took)))?;
        Some(Self { tokens, rate })
    }

    /// The time these tokens took at this rate, in microseconds.
    #[must_use]
    pub(super) fn micros(self) -> u128 {
        let tokens = u128::from(self.tokens.get());
        let rate = u128::from(self.rate.milli());
        tokens
            .saturating_mul(MILLI)
            .saturating_mul(MICROS_PER_SECOND)
            .saturating_add(rate / 2)
            / rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_is_never_zero_and_never_beyond_what_a_float_holds() {
        assert_eq!(Rate::try_from(0), Err(RateError::Zero), "zero is no rate");
        assert_eq!(
            Rate::try_from(MAX_MILLI + 1),
            Err(RateError::TooLarge {
                milli: MAX_MILLI + 1
            }),
            "past 2^53 a f64 would round"
        );
        assert_eq!(
            Rate::try_from(47_231).map(Rate::milli),
            Ok(47_231),
            "any other figure is kept as read"
        );
    }

    #[test]
    fn a_rate_over_tokens_and_time_is_rounded_to_the_nearest_thousandth() {
        // 59 tokens in 1,249,166 µs is 47.2315… tokens a second.
        let rate = Rate::over(Tokens::new(59), Micros::new(1_249_166)).expect("a rate");
        assert_eq!(
            rate.milli(),
            47_232,
            "59 000 000 000 / 1 249 166 = 47231.5…, which rounds up"
        );
        assert_eq!(
            Rate::over(Tokens::new(0), Micros::new(5)),
            None,
            "no tokens, no rate"
        );
        assert_eq!(
            Rate::over(Tokens::new(5), Micros::new(0)),
            None,
            "no time, no rate"
        );
    }

    #[test]
    fn a_rate_is_written_as_an_integer_and_reads_back() {
        let pace = Pace {
            tokens: Tokens::new(59),
            rate: Rate::try_from(47_231).expect("a rate"),
        };
        let text = serde_json::to_string(&pace).expect("serialises");
        assert_eq!(
            text, r#"{"tokens":59,"milli_per_second":47231}"#,
            "a pace is flat, its rate an integer of thousandths"
        );
        assert_eq!(
            serde_json::from_str::<Pace>(&text).expect("reads"),
            pace,
            "and reads back"
        );
        assert!(
            serde_json::from_str::<Pace>(r#"{"tokens":59,"milli_per_second":0}"#).is_err(),
            "a zero rate is refused when read"
        );
    }

    #[test]
    fn a_reported_pace_takes_the_servers_own_rate_before_the_tokens_over_its_time() {
        let own = Pace::reported(
            Some(Tokens::new(10)),
            Some(Micros::new(1_000_000)),
            Some(99_000),
        )
        .expect("a pace");
        assert_eq!(
            own.rate.milli(),
            99_000,
            "the per-second figure wins over the 10 tokens in 1 s the milliseconds say"
        );
        let derived = Pace::reported(Some(Tokens::new(10)), Some(Micros::new(1_000_000)), None)
            .expect("a pace");
        assert_eq!(
            derived.rate.milli(),
            10_000,
            "without it, the tokens over the time"
        );
        let zero_rate = Pace::reported(Some(Tokens::new(10)), Some(Micros::new(500_000)), Some(0))
            .expect("a pace");
        assert_eq!(
            zero_rate.rate.milli(),
            20_000,
            "a rate of zero is no rate, and the time is read"
        );
        assert_eq!(
            Pace::reported(Some(Tokens::new(10)), Some(Micros::new(0)), Some(0)),
            None,
            "a server that did no work measured nothing"
        );
        assert_eq!(
            Pace::reported(Some(Tokens::new(0)), Some(Micros::new(5)), Some(5)),
            None,
            "no tokens counted, no pace"
        );
        assert_eq!(
            Pace::reported(None, Some(Micros::new(5)), Some(5)),
            None,
            "tokens not counted, no pace"
        );
    }
}
