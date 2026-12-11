//! Base64, RFC 4648 §4: the standard alphabet, padded with `=`. The encoder is ours so the crate takes no dependency for
//! thirty lines (R35); the fake server decodes with its own decoder, so a defect here cannot hide behind a twin.

/// The alphabet of RFC 4648 §4, table 1.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The padding character.
const PAD: u8 = b'=';

/// The length of the padded encoding of `len` bytes.
#[must_use]
pub(crate) const fn encoded_len(len: usize) -> usize {
    len.div_ceil(3).saturating_mul(4)
}

/// The alphabet's character for the low six bits of `sextet`.
fn symbol(sextet: u8) -> u8 {
    ALPHABET
        .get(usize::from(sextet & 0x3f))
        .copied()
        .unwrap_or(PAD)
}

/// Appends the padded base64 of `bytes` to `out`.
pub(crate) fn encode_into(bytes: &[u8], out: &mut Vec<u8>) {
    out.reserve(encoded_len(bytes.len()));
    let mut groups = bytes.chunks_exact(3);
    for group in groups.by_ref() {
        if let [a, b, c] = *group {
            out.extend_from_slice(&[
                symbol(a >> 2),
                symbol((a << 4) | (b >> 4)),
                symbol((b << 2) | (c >> 6)),
                symbol(c),
            ]);
        }
    }
    match *groups.remainder() {
        [a] => out.extend_from_slice(&[symbol(a >> 2), symbol(a << 4), PAD, PAD]),
        [a, b] => out.extend_from_slice(&[
            symbol(a >> 2),
            symbol((a << 4) | (b >> 4)),
            symbol(b << 2),
            PAD,
        ]),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(bytes: &[u8]) -> String {
        let mut out = Vec::new();
        encode_into(bytes, &mut out);
        String::from_utf8(out).unwrap()
    }

    /// RFC 4648 §10, the seven test vectors.
    #[test]
    fn the_rfc_4648_vectors_encode_as_the_rfc_writes_them() {
        for (plain, base64) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(
                encoded(plain.as_bytes()),
                base64,
                "RFC 4648 §10 gives {plain:?} as {base64:?}"
            );
        }
    }

    #[test]
    fn every_byte_value_and_the_last_two_symbols_encode_right() {
        assert_eq!(
            encoded(&[0xfb, 0xff, 0xbf]),
            "+/+/",
            "the sextets 62 and 63 are `+` and `/` in the standard alphabet"
        );
        assert_eq!(
            encoded(&[0x00, 0x10, 0x83, 0x10, 0x51, 0x87]),
            "ABCDEFGH",
            "the sextets 0 to 7 are A to H, six bytes making eight symbols"
        );
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(
            encoded(&all).len(),
            encoded_len(all.len()),
            "the encoded length is four symbols per started group of three bytes"
        );
    }

    #[test]
    fn encoding_appends_and_does_not_clear() {
        let mut out = b"data:".to_vec();
        encode_into(b"f", &mut out);
        assert_eq!(
            out, b"data:Zg==",
            "the encoder appends to what the caller has written"
        );
    }
}
