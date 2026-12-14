use std::fmt;

use ring::digest;

// PIN(2026-12-11): the fake's own choice [u]. A real server's cost follows the image's size and the model's encoder, and
// is not copied. It is fixed so that a test's counts do not move with the bytes of its fixture.
pub(crate) const IMAGE_TOKENS: usize = 64;

pub(crate) const PLACEHOLDER: &str = "image:sha256:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenImage {
    pub media: String,
    pub bytes: Vec<u8>,
}

impl SeenImage {
    #[must_use]
    pub fn sha256(&self) -> String {
        hex(digest::digest(&digest::SHA256, &self.bytes).as_ref())
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UrlError {
    NotDataUrl,
    NotBase64,
    NotImage(String),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeError {
    Length(usize),
    Symbol { at: usize },
    Padding,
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
