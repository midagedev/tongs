//! Units as types (R7): token counts, byte counts, durations and wall-clock instants cross every function boundary as
//! these newtypes, converted once where they are read. Each is a `u64` on the wire and in the journal, written as a
//! bare JSON number.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Defines one `u64` unit newtype with its constructor, accessor and `Display` suffix.
macro_rules! unit {
    ($(#[$doc:meta])* $name:ident, $suffix:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(u64);

        impl $name {
            /// Wraps a count already in this unit.
            #[must_use]
            pub const fn new(value: u64) -> Self {
                Self(value)
            }

            /// The count as a plain number, for arithmetic at the edge that reads or prints it.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }

            /// The sum, or `None` when it does not fit in a `u64` (R7: arithmetic on counts is checked).
            #[must_use]
            pub const fn checked_add(self, other: Self) -> Option<Self> {
                match self.0.checked_add(other.0) {
                    Some(sum) => Some(Self(sum)),
                    None => None,
                }
            }

            /// The difference, or `None` when `other` is larger.
            #[must_use]
            pub const fn checked_sub(self, other: Self) -> Option<Self> {
                match self.0.checked_sub(other.0) {
                    Some(difference) => Some(Self(difference)),
                    None => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!("{}", $suffix), self.0)
            }
        }
    };
}

unit!(
    /// A number of tokens, as an engine counts them (prompt, cached, completion) or as a fact states them.
    Tokens,
    " tokens"
);
unit!(
    /// A number of bytes: a journal's length, a cut, a state's size.
    Bytes,
    " B"
);
unit!(
    /// A duration in milliseconds.
    Millis,
    " ms"
);
unit!(
    /// An instant: milliseconds since the Unix epoch, as the clock seat reads it (an entry's `at`).
    UnixMillis,
    " ms since the epoch"
);

impl Millis {
    /// The duration as a person or a model reads it: whole seconds (`2 s`), or milliseconds when it is not a whole
    /// number of seconds (`1500 ms`). The one wording of a timeout in the shell tool's result and a command's note.
    #[must_use]
    pub fn words(self) -> String {
        if self.0.is_multiple_of(1000) {
            format!("{} s", self.0 / 1000)
        } else {
            format!("{} ms", self.0)
        }
    }
}

impl Bytes {
    /// The length of a byte buffer. A `usize` always fits in a `u64` on the targets tongs ships (64-bit only), and the
    /// conversion saturates rather than panic anywhere else.
    #[must_use]
    pub fn of_len(len: usize) -> Self {
        Self(u64::try_from(len).unwrap_or(u64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_print_with_their_unit_and_serialise_as_bare_numbers() {
        assert_eq!(
            Tokens::new(12).to_string(),
            "12 tokens",
            "the unit names itself"
        );
        assert_eq!(
            serde_json::to_string(&Bytes::new(7)).unwrap(),
            "7",
            "a unit is a bare JSON number in the journal"
        );
        assert_eq!(
            Millis::new(1).checked_sub(Millis::new(2)),
            None,
            "a negative duration is refused, not wrapped"
        );
    }
}
