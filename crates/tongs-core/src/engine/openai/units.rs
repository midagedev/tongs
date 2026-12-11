//! The counts and the instant this layer reads off the wire, as types (R7).
//!
//! These are the adapter's layer's own: the core's newtypes of the same names replace them when the adapter maps this
//! layer onto the engine contract (design §4.1), and nothing else changes at the call sites.

use std::fmt;
use std::time::Duration;

/// A count of tokens, as a server reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tokens(u64);

impl Tokens {
    /// `count` tokens.
    #[must_use]
    pub const fn new(count: u64) -> Self {
        Self(count)
    }

    /// The count.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The sum, or `None` when it does not fit: a count from the wire is never added unchecked.
    #[must_use]
    pub const fn checked_add(self, other: Self) -> Option<Self> {
        match self.0.checked_add(other.0) {
            Some(sum) => Some(Self(sum)),
            None => None,
        }
    }
}

impl fmt::Display for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} tokens", self.0)
    }
}

/// A span of time in whole milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Millis(u64);

impl Millis {
    /// `count` milliseconds.
    #[must_use]
    pub const fn new(count: u64) -> Self {
        Self(count)
    }

    /// The milliseconds of `span`, cut down to whole ones; a span too long for the count is the largest count.
    #[must_use]
    pub fn from_duration(span: Duration) -> Self {
        Self(u64::try_from(span.as_millis()).unwrap_or(u64::MAX))
    }

    /// The count.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for Millis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ms", self.0)
    }
}

/// An instant a server named: milliseconds since the Unix epoch (the date of a `Retry-After`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnixMillis(u64);

impl UnixMillis {
    /// The instant `count` milliseconds after the epoch.
    #[must_use]
    pub const fn new(count: u64) -> Self {
        Self(count)
    }

    /// The count.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for UnixMillis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ms since the epoch", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sum_that_does_not_fit_is_none_instead_of_wrapping() {
        assert_eq!(
            Tokens::new(2).checked_add(Tokens::new(3)),
            Some(Tokens::new(5)),
            "a sum that fits is the sum"
        );
        assert_eq!(
            Tokens::new(u64::MAX).checked_add(Tokens::new(1)),
            None,
            "a count from the wire must never wrap"
        );
    }

    #[test]
    fn a_span_is_cut_to_whole_milliseconds_and_saturates() {
        assert_eq!(
            Millis::from_duration(Duration::from_micros(2_999)),
            Millis::new(2),
            "sub-millisecond parts are cut"
        );
        assert_eq!(
            Millis::from_duration(Duration::MAX),
            Millis::new(u64::MAX),
            "a span beyond the count is the largest count"
        );
    }
}
