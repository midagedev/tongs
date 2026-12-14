use std::fmt;

use crate::engine::{CountRefusal, Counted};
use crate::units::Tokens;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Counting {
    Untried,
    Server,
    Refused(CountRefusal),
}

impl Counting {
    pub(crate) const fn asks(&self) -> bool {
        match self {
            Self::Untried | Self::Server => true,
            Self::Refused(_) => false,
        }
    }

    pub(crate) fn after(&self, counted: &Counted) -> Self {
        match (self, counted) {
            (Self::Untried | Self::Server, Counted::Tokens(_))
            | (Self::Server, Counted::Refused(_)) => Self::Server,
            (Self::Untried, Counted::Refused(CountRefusal::Cancelled)) => Self::Untried,
            (Self::Untried, Counted::Refused(why)) => Self::Refused(why.clone()),
            (Self::Refused(_), Counted::Tokens(_) | Counted::Refused(_)) => self.clone(),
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
