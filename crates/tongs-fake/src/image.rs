//! Images as the fake reads them: a `data:` URL in an `image_url` part, decoded by this crate's own base64 decoder.
//!
//! The decoder shares no code with tongs-core's encoder, and it is stricter than most servers' (padded, canonical, no
//! whitespace), so a test that compares the bytes the fake decoded with the file the client read cannot pass because two
//! copies of one mistake agree, and an encoder that is lax is caught here. The fake counts an image as a fixed number of
//! tokens ([`IMAGE_TOKENS`]), never by the length of its base64: a real server's count follows the image's size and its
//! encoder, which no test of the harness needs to know.

use std::fmt;

use ring::digest;

/// What an image costs in tokens, whatever its size.
// PIN(2026-12-11): the fake's own choice [u]. A real server's cost follows the image's size and the model's encoder, and
// is not copied. It is fixed so that a test's counts do not move with the bytes of its fixture.
pub(crate) const IMAGE_TOKENS: usize = 64;

/// The text that stands for an image's bytes in a message's canonical render: the bytes' own SHA-256, so two images
/// are the same part of a prompt exactly when their bytes are.
pub(crate) const PLACEHOLDER: &str = "image:sha256:";

/// An image a request carried, as the fake decoded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenImage {
    /// The media type its `data:` URL named, `image/png` for `data:image/png;base64,…`.
    pub media: String,
    /// The bytes the fake decoded from the URL's base64.
    pub bytes: Vec<u8>,
}

impl SeenImage {
    /// The SHA-256 of the decoded bytes, as 64 lowercase hex digits.
    #[must_use]
    pub fn sha256(&self) -> String {
        hex(digest::digest(&digest::SHA256, &self.bytes).as_ref())
    }
}

/// Lowercase hex of `bytes`.
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            out.push(
                DIGITS
                    .get(usize::from(nibble))
                    .map_or('0', |&digit| char::from(digit)),
            );
        }
    }
    out
}

/// Why a `data:` URL is not an image the fake reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UrlError {
    /// It does not start with `data:`.
    NotDataUrl,
    /// It has no `;base64,` after the media type.
    NotBase64,
    /// The media type is not `image/<subtype>`.
    NotImage(String),
    /// The payload is not canonical padded base64.
    Base64(DecodeError),
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotDataUrl => f.write_str("the url is not a data: URL"),
            Self::NotBase64 => f.write_str("the data: URL has no ';base64,' after its media type"),
            Self::NotImage(media) => write!(f, "the media type '{media}' is not image/<subtype>"),
            Self::Base64(error) => write!(f, "the base64 is not valid: {error}"),
        }
    }
}

/// Reads the image in `url`, `data:<media>;base64,<payload>`.
pub(crate) fn read_data_url(url: &str) -> Result<SeenImage, UrlError> {
    let rest = url.strip_prefix("data:").ok_or(UrlError::NotDataUrl)?;
    let (media, payload) = rest.split_once(";base64,").ok_or(UrlError::NotBase64)?;
    let is_image = media
        .strip_prefix("image/")
        .is_some_and(|subtype| !subtype.is_empty() && !subtype.contains(['/', ';', ',']));
    if !is_image {
        return Err(UrlError::NotImage(media.to_owned()));
    }
    let bytes = decode(payload).map_err(UrlError::Base64)?;
    Ok(SeenImage {
        media: media.to_owned(),
        bytes,
    })
}

/// Why a base64 text is not canonical (RFC 4648 §4, with padding).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// The length is not a multiple of four.
    Length(usize),
    /// A byte that is not in the alphabet, or padding before the end.
    Symbol {
        /// Its position.
        at: usize,
    },
    /// More than two `=`, or `=` where a symbol is due.
    Padding,
    /// The unused bits of the last symbol are not zero, so the text is not what an encoder writes.
    TrailingBits,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length(len) => write!(f, "{len} characters is not a multiple of four"),
            Self::Symbol { at } => write!(f, "character {at} is not in the base64 alphabet"),
            Self::Padding => f.write_str("the padding is not one or two '=' closing the text"),
            Self::TrailingBits => f.write_str("the unused bits of the last character are not zero"),
        }
    }
}

/// The value of one base64 symbol.
fn sextet(symbol: u8) -> Option<u32> {
    match symbol {
        b'A'..=b'Z' => Some(u32::from(symbol - b'A')),
        b'a'..=b'z' => Some(u32::from(symbol - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(symbol - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes padded, canonical base64: every group of four symbols is three bytes, the last may end in one or two `=`
/// for two or one, and the bits the last symbol does not use are zero.
pub(crate) fn decode(text: &str) -> Result<Vec<u8>, DecodeError> {
    let symbols = text.as_bytes();
    if !symbols.len().is_multiple_of(4) {
        return Err(DecodeError::Length(symbols.len()));
    }
    let groups = symbols.len() / 4;
    let mut out = Vec::with_capacity(groups * 3);
    for (group, chunk) in symbols.chunks_exact(4).enumerate() {
        let padding = if group + 1 == groups {
            chunk
                .iter()
                .rev()
                .take_while(|&&symbol| symbol == b'=')
                .count()
        } else {
            0
        };
        if padding > 2 {
            return Err(DecodeError::Padding);
        }
        let mut bits: u32 = 0;
        for (place, &symbol) in chunk.iter().take(4 - padding).enumerate() {
            let value = sextet(symbol).ok_or(DecodeError::Symbol {
                at: group * 4 + place,
            })?;
            bits = (bits << 6) | value;
        }
        // The missing symbols are zeros, so a group is always 24 bits and the bytes it does not carry must be zero.
        let [_, high, mid, low] = (bits << (6 * padding)).to_be_bytes();
        match padding {
            0 => out.extend_from_slice(&[high, mid, low]),
            1 if low == 0 => out.extend_from_slice(&[high, mid]),
            2 if mid == 0 && low == 0 => out.push(high),
            _ => return Err(DecodeError::TrailingBits),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
