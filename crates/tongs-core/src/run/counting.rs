use std::fmt;

use super::timer::Timer;
use crate::engine::{CancellationToken, CountRefusal, Counted, Engine, EngineId};
use crate::units::{Millis, Tokens};
use crate::wire::ChatRequest;

// PIN(2026-12-14): 2 s, a design value [d]. Counted on bloomery-serve 0.4.7 (RTX 5090, 20 tools, best of 3) [m]:
// 11,991 tokens 3.6 ms, 42,771 15.5 ms, 83,811 41.8 ms, 166,011 132.9 ms. 2 s is 15 times the largest; growth fitted on
// the last two (power 1.7, about 0.3 s at 262,144) puts it past 600,000 tokens [d]. A slower count falls back to the
// estimate for that turn, and the server's own refusal stands behind it.
pub const COUNT_LIMIT: Millis = Millis::new(2_000);

pub(crate) async fn count_within(
    engine: &dyn Engine,
    request: &ChatRequest,
    cancel: &CancellationToken,
    timer: &dyn Timer,
) -> Counted {
    tokio::select! {
        biased;
        counted = engine.count_input(request, cancel) => counted,
        () = timer.sleep(COUNT_LIMIT) => Counted::Refused(CountRefusal::TimedOut { waited: COUNT_LIMIT }),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Counting {
    Untried,
    Server,
    Absent(CountRefusal),
}

impl Counting {
    pub(crate) const fn asks(&self) -> bool {
        match self {
            Self::Untried | Self::Server => true,
            Self::Absent(_) => false,
        }
    }

    pub(crate) fn after(&self, counted: &Counted) -> Self {
        match counted {
            Counted::Tokens(_) => Self::Server,
            Counted::Refused(why) if why.ends_asking() => Self::Absent(why.clone()),
            Counted::Refused(_) => match self {
                Self::Server => Self::Server,
                Self::Untried | Self::Absent(_) => self.clone(),
            },
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Countings {
    engines: Vec<CountedFor>,
}

#[derive(Debug)]
struct CountedFor {
    engine: EngineId,
    counting: Counting,
}

impl Countings {
    pub(crate) fn of(&self, engine: &EngineId) -> Counting {
        self.engines
            .iter()
            .find(|for_engine| for_engine.engine == *engine)
            .map_or(Counting::Untried, |for_engine| for_engine.counting.clone())
    }

    pub(crate) fn set(&mut self, engine: &EngineId, counting: Counting) {
        match self
            .engines
            .iter_mut()
            .find(|for_engine| for_engine.engine == *engine)
        {
            Some(for_engine) => for_engine.counting = counting,
            None => self.engines.push(CountedFor {
                engine: engine.clone(),
                counting,
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Reported(Tokens),
    Counted(Tokens),
    Estimated(Tokens),
    Unknown,
}

impl Size {
    #[must_use]
    pub const fn of(counted: Option<Tokens>, estimated: Option<Tokens>) -> Self {
        match (counted, estimated) {
            (Some(tokens), _) => Self::Counted(tokens),
            (None, Some(tokens)) => Self::Estimated(tokens),
            (None, None) => Self::Unknown,
        }
    }

    #[must_use]
    pub const fn reported(self, tokens: Option<Tokens>) -> Self {
        match tokens {
            Some(tokens) => Self::Reported(tokens),
            None => self,
        }
    }

    #[must_use]
    pub const fn tokens(self) -> Option<Tokens> {
        match self {
            Self::Reported(tokens) | Self::Counted(tokens) | Self::Estimated(tokens) => {
                Some(tokens)
            }
            Self::Unknown => None,
        }
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reported(tokens) => write!(f, "the request is {tokens} (the server's number)"),
            Self::Counted(tokens) => write!(f, "the request is {tokens} (counted by the server)"),
            Self::Estimated(tokens) => write!(
                f,
                "the request is at least {tokens} (the last prompt's count; this request was not counted)"
            ),
            Self::Unknown => f.write_str("the size of the request is not known"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capacity {
    Reported(Tokens),
    Planned(Tokens),
    Unknown,
}

impl Capacity {
    #[must_use]
    pub const fn of(reported: Option<Tokens>, planned: Option<Tokens>) -> Self {
        match (reported, planned) {
            (Some(tokens), _) => Self::Reported(tokens),
            (None, Some(tokens)) => Self::Planned(tokens),
            (None, None) => Self::Unknown,
        }
    }

    #[must_use]
    pub const fn tokens(self) -> Option<Tokens> {
        match self {
            Self::Reported(tokens) | Self::Planned(tokens) => Some(tokens),
            Self::Unknown => None,
        }
    }
}

impl fmt::Display for Capacity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reported(tokens) => write!(f, "the window is {tokens} (the server's number)"),
            Self::Planned(tokens) => {
                write!(f, "the window is {tokens} (the one tongs plans against)")
            }
            Self::Unknown => f.write_str("the window is not known"),
        }
    }
}
