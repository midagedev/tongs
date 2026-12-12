//! The clock's reading of one request as its stream goes: a value built delta by delta, consumed once at the end.
//!
//! The phases are [`Timing`]'s variants, and each owns exactly the instants that exist in it (R40): a request that was
//! sent has no first delta yet, so there is no `first` to be read before it. The clock is the seat the run passes in and
//! reads once per delta (R18, R42); nothing here reads one.

use crate::units::{Millis, UnixMillis};

/// Where a request's stream stands, on the clock seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Timing {
    /// The request was sent at `at`; no delta has come.
    Sent {
        /// When it was sent.
        at: UnixMillis,
    },
    /// Deltas are arriving.
    Streaming {
        /// When the request was sent.
        sent: UnixMillis,
        /// When the first delta came.
        first: UnixMillis,
        /// When the latest delta came (the first, until another does).
        last: UnixMillis,
    },
}

/// What one delta was to the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrival {
    /// The first of the answer, `waited` after the request was sent.
    First {
        /// How long after the request was sent.
        waited: Millis,
    },
    /// A later one.
    Later,
}

/// What the clock saw of a finished request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Observed {
    /// From the request sent to the first delta; absent when none came.
    pub(crate) first_token: Option<Millis>,
    /// From the first delta to the last; absent when none came (zero when exactly one did).
    pub(crate) span: Option<Millis>,
    /// From the request sent to the end.
    pub(crate) wall: Millis,
}

/// The milliseconds from `from` to `to`; zero when the clock stepped back between them (the wall clock can, and a span
/// is never negative).
fn since(from: UnixMillis, to: UnixMillis) -> Millis {
    Millis::new(to.get().saturating_sub(from.get()))
}

impl Timing {
    /// A request sent at `at`.
    pub(crate) const fn sent(at: UnixMillis) -> Self {
        Self::Sent { at }
    }

    /// A delta arrived at `now`: the next phase, and whether it was the first.
    pub(crate) fn arrive(self, now: UnixMillis) -> (Self, Arrival) {
        match self {
            Self::Sent { at } => (
                Self::Streaming {
                    sent: at,
                    first: now,
                    last: now,
                },
                Arrival::First {
                    waited: since(at, now),
                },
            ),
            Self::Streaming { sent, first, .. } => (
                Self::Streaming {
                    sent,
                    first,
                    last: now,
                },
                Arrival::Later,
            ),
        }
    }

    /// The request ended at `now`: what the clock saw, consuming the timing.
    pub(crate) fn end(self, now: UnixMillis) -> Observed {
        match self {
            Self::Sent { at } => Observed {
                first_token: None,
                span: None,
                wall: since(at, now),
            },
            Self::Streaming { sent, first, last } => Observed {
                first_token: Some(since(sent, first)),
                span: Some(since(first, last)),
                wall: since(sent, now),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> UnixMillis {
        UnixMillis::new(ms)
    }

    #[test]
    fn the_first_delta_names_the_wait_and_later_ones_move_only_the_last_instant() {
        let timing = Timing::sent(at(1_000));
        let (timing, first) = timing.arrive(at(1_400));
        assert_eq!(
            first,
            Arrival::First {
                waited: Millis::new(400)
            },
            "the first delta came 400 ms after the request"
        );
        let (timing, later) = timing.arrive(at(1_900));
        assert_eq!(later, Arrival::Later, "a second delta is not the first");
        let observed = timing.end(at(2_000));
        assert_eq!(
            observed,
            Observed {
                first_token: Some(Millis::new(400)),
                span: Some(Millis::new(500)),
                wall: Millis::new(1_000),
            },
            "400 ms to the first token, 500 ms from the first delta to the last, 1000 ms in all"
        );
    }

    #[test]
    fn a_request_with_no_delta_has_a_wall_and_nothing_else() {
        let observed = Timing::sent(at(10)).end(at(25));
        assert_eq!(
            observed,
            Observed {
                first_token: None,
                span: None,
                wall: Millis::new(15)
            },
            "no first token, no span"
        );
    }

    #[test]
    fn a_clock_that_steps_back_gives_a_zero_span_not_a_wrapped_one() {
        let (timing, _) = Timing::sent(at(100)).arrive(at(200));
        let (timing, _) = timing.arrive(at(150));
        let observed = timing.end(at(120));
        assert_eq!(
            (observed.span, observed.wall),
            (Some(Millis::new(0)), Millis::new(20)),
            "the later delta read earlier than the first: a span of zero, not a huge one"
        );
    }
}
