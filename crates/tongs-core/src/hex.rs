//! Fixed-size byte values written as lowercase hex: entry and session ids (16 bytes) and prefix digests (32 bytes).
//! One macro defines each type so the three share one text rule: exactly two lowercase hex digits a byte, nothing
//! else, in the journal, in a directory name and in an error message alike.

/// Writes `bytes` as lowercase hex into `out`, which must be twice as long; a shorter `out` keeps the leading digits.
pub(crate) fn encode_into(bytes: &[u8], out: &mut [u8]) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for (byte, pair) in bytes.iter().zip(out.chunks_exact_mut(2)) {
        if let [high, low] = pair {
            *high = DIGITS.get(usize::from(byte >> 4)).copied().unwrap_or(b'0');
            *low = DIGITS
                .get(usize::from(byte & 0x0f))
                .copied()
                .unwrap_or(b'0');
        }
    }
}

/// Reads exactly `2 * N` lowercase hex digits into `N` bytes; anything else (another length, an uppercase digit, a
/// sign, whitespace) is `None`.
pub(crate) fn decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N {
        return None;
    }
    let mut bytes = [0u8; N];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        let [high, low] = pair else { return None };
        *byte = (value(*high)? << 4) | value(*low)?;
    }
    Some(bytes)
}

/// The value of one lowercase hex digit.
fn value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

/// Defines a `[u8; $len]` newtype written as `2 * $len` lowercase hex digits: `Display`, `Debug`, `FromStr` (failing
/// with [`crate::ids::ParseIdError`]) and serde as a JSON string.
macro_rules! hex_type {
    ($(#[$doc:meta])* $name:ident, $len:literal, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; $len]);

        impl $name {
            /// The value with these bytes.
            #[must_use]
            pub const fn from_bytes(bytes: [u8; $len]) -> Self {
                Self(bytes)
            }

            /// The bytes, most significant first (the order the hex text is written in).
            #[must_use]
            pub const fn to_bytes(self) -> [u8; $len] {
                self.0
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                let mut text = [0u8; 2 * $len];
                $crate::hex::encode_into(&self.0, &mut text);
                // Every byte written is an ASCII hex digit, so the text is UTF-8; the fallback is never taken.
                f.write_str(::std::str::from_utf8(&text).unwrap_or_default())
            }
        }

        impl ::std::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self)
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = $crate::ids::ParseIdError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                $crate::hex::decode::<$len>(text)
                    .map(Self)
                    .ok_or_else(|| $crate::ids::ParseIdError::NotHex {
                        what: $what,
                        digits: 2 * $len,
                        text: text.to_owned(),
                    })
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct Text;

                impl ::serde::de::Visitor<'_> for Text {
                    type Value = $name;

                    fn expecting(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                        write!(f, concat!("a ", $what, " as {} lowercase hex digits"), 2 * $len)
                    }

                    fn visit_str<E: ::serde::de::Error>(self, text: &str) -> Result<$name, E> {
                        text.parse().map_err(E::custom)
                    }
                }

                deserializer.deserialize_str(Text)
            }
        }
    };
}

pub(crate) use hex_type;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_refuses_everything_but_lowercase_digits() {
        let mut out = [0u8; 4];
        encode_into(&[0x0f, 0xa0], &mut out);
        assert_eq!(
            &out, b"0fa0",
            "two lowercase digits a byte, high nibble first"
        );
        assert_eq!(
            decode::<2>("0fa0"),
            Some([0x0f, 0xa0]),
            "decode inverts encode"
        );
        assert_eq!(
            decode::<2>("0FA0"),
            None,
            "uppercase is not the canonical text"
        );
        assert_eq!(decode::<2>("0fa"), None, "a short text is refused");
        assert_eq!(decode::<2>("+fa0"), None, "a sign is not a digit");
    }
}
