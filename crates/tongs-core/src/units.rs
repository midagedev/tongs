use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! unit {
    ($(#[$doc:meta])* $name:ident, $suffix:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(u64);

        impl $name {
            #[must_use]
            pub const fn new(value: u64) -> Self {
                Self(value)
            }

            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }

            #[must_use]
            pub const fn checked_add(self, other: Self) -> Option<Self> {
                match self.0.checked_add(other.0) {
                    Some(sum) => Some(Self(sum)),
                    None => None,
                }
            }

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

unit!(Tokens, " tokens");
unit!(Bytes, " B");
unit!(Millis, " ms");
unit!(UnixMillis, " ms since the epoch");

impl Millis {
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
    #[must_use]
    pub fn of_len(len: usize) -> Self {
        Self(u64::try_from(len).unwrap_or(u64::MAX))
    }

    // WHY: a limit is said cut, never rounded up: more than there is would mislead.
    #[must_use]
    pub fn memory_words(self) -> String {
        let bytes = u128::from(self.0);
        let mib = bytes >> 20;
        if mib < 1024 {
            format!("{} MB", mib.max(1))
        } else {
            format!("{} GB", one_decimal((bytes * 10) >> 30))
        }
    }
}

#[must_use]
pub fn one_decimal(tenths: u128) -> String {
    match (tenths / 10, tenths % 10) {
        (whole, 0) => whole.to_string(),
        (whole, tenth) => format!("{whole}.{tenth}"),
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

    #[test]
    fn an_amount_of_memory_is_said_in_gigabytes_or_megabytes_and_cut_to_one_decimal() {
        for (bytes, want) in [
            (1, "1 MB"),
            (268_435_456, "256 MB"),
            (1_073_741_823, "1023 MB"),
            (1_073_741_824, "1 GB"),
            (1_717_986_917, "1.5 GB"),
            (2_147_483_647, "1.9 GB"),
            (8_589_934_592, "8 GB"),
            (u64::MAX, "17179869183.9 GB"),
        ] {
            assert_eq!(Bytes::new(bytes).memory_words(), want, "{bytes} bytes");
        }
    }
}
