//! Standard base64 (RFC 4648 §4, with padding) to bytes: how the protocol sends a screenshot.

/// The value of one character of the alphabet.
fn value(byte: u8) -> Option<u32> {
    let value = match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    };
    Some(u32::from(value))
}

/// The bytes `text` encodes; `None` for a character outside the alphabet, a length that is not a multiple of four, or
/// padding anywhere but the end.
#[must_use]
pub(super) fn decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let quads = bytes.chunks_exact(4);
    let last = quads.len().checked_sub(1);
    for (index, quad) in quads.enumerate() {
        let pad = quad.iter().rev().take_while(|byte| **byte == b'=').count();
        if pad > 2 || (pad > 0 && Some(index) != last) {
            return None;
        }
        let mut word = 0_u32;
        for byte in quad.iter().take(4 - pad) {
            word = word << 6 | value(*byte)?;
        }
        word <<= 6 * u32::try_from(pad).ok()?;
        let [_, first, second, third] = word.to_be_bytes();
        out.push(first);
        if pad < 2 {
            out.push(second);
        }
        if pad < 1 {
            out.push(third);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decodes_the_rfc_vectors() {
        for (text, bytes) in [
            ("", &b""[..]),
            ("Zg==", b"f"),
            ("Zm8=", b"fo"),
            ("Zm9v", b"foo"),
            ("Zm9vYg==", b"foob"),
            ("Zm9vYmE=", b"fooba"),
            ("Zm9vYmFy", b"foobar"),
            ("+/+/", &[0xfb, 0xff, 0xbf][..]),
        ] {
            assert_eq!(
                decode(text).as_deref(),
                Some(bytes),
                "RFC 4648 §10's vector {text:?} must decode to its bytes"
            );
        }
    }

    #[test]
    fn refuses_what_is_not_base64() {
        for text in ["Zg=", "Z===", "Zg==Zg==", "Zm9v!A==", "Zm9"] {
            assert_eq!(
                decode(text),
                None,
                "{text:?} is not standard padded base64 and must be refused, not decoded to something"
            );
        }
    }
}
