use crate::units::{Millis, UnixMillis};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Timing {
    Sent {
        at: UnixMillis,
    },
    Streaming {
        sent: UnixMillis,
        first: UnixMillis,
        last: UnixMillis,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrival {
    First { waited: Millis },
    Later,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Observed {
    pub(crate) first_token: Option<Millis>,
    pub(crate) span: Option<Millis>,
    pub(crate) wall: Millis,
}

fn since(from: UnixMillis, to: UnixMillis) -> Millis {
    Millis::new(to.get().saturating_sub(from.get()))
}

impl Timing {
    pub(crate) const fn sent(at: UnixMillis) -> Self {
        Self::Sent { at }
    }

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
