use super::ImageMedia;

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

const GIF_BLOCKS: [u8; 3] = [0x21, 0x2c, 0x3b];

const WEBP_FIRST_CHUNKS: [&[u8; 4]; 3] = [b"VP8 ", b"VP8L", b"VP8X"];

const BMP_DIB_SIZES: [u32; 8] = [12, 16, 40, 52, 56, 64, 108, 124];

const BMP_FILE_HEADER: u32 = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Webp,
    Gif,
    Bmp,
}

impl Format {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sniffed {
    Sendable(ImageMedia),
    Other(Format),
    NotAnImage,
}

#[must_use]
pub fn sniff(bytes: &[u8]) -> Sniffed {
    if bytes.starts_with(&PNG_MAGIC) {
        Sniffed::Sendable(ImageMedia::Png)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Sniffed::Sendable(ImageMedia::Jpeg)
    } else if is_gif(bytes) {
        Sniffed::Other(Format::Gif)
    } else if is_webp(bytes) {
        Sniffed::Other(Format::Webp)
    } else if is_bmp(bytes) {
        Sniffed::Other(Format::Bmp)
    } else {
        Sniffed::NotAnImage
    }
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(field(bytes, at)?))
}

fn is_gif(bytes: &[u8]) -> bool {
    if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return false;
    }
    let Some(&flags) = bytes.get(10) else {
        return false;
    };
    let table: usize = if flags & 0x80 == 0 {
        0
    } else {
        3_usize << (usize::from(flags & 0x07) + 1)
    };
    bytes
        .get(13_usize.saturating_add(table))
        .is_some_and(|block| GIF_BLOCKS.contains(block))
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF")
        && bytes.get(8..12) == Some(b"WEBP".as_slice())
        && bytes.get(12..16).is_some_and(|chunk| {
            WEBP_FIRST_CHUNKS
                .iter()
                .any(|name| name.as_slice() == chunk)
        })
}

fn is_bmp(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"BM") || bytes.get(6..10) != Some([0_u8; 4].as_slice()) {
        return false;
    }
    let (Some(offset), Some(header)) = (le32(bytes, 10), le32(bytes, 14)) else {
        return false;
    };
    BMP_DIB_SIZES.contains(&header)
        && BMP_FILE_HEADER
            .checked_add(header)
            .is_some_and(|headers| offset >= headers)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Damage {
    Truncated,
    NoIhdr,
    BadMarker,
    NoFrame,
    ZeroSize,
}

impl Damage {
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Truncated => "the file ends inside its header",
            Self::NoIhdr => "the first chunk is not a 13-byte IHDR",
            Self::BadMarker => "a marker segment is malformed",
            Self::NoFrame => "the image data starts before any frame header",
            Self::ZeroSize => "the header gives a width or height of zero",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ending {
    Unfinished,
    Padded { extra: usize },
}

impl Ending {
    #[must_use]
    pub fn describe(self, media: ImageMedia) -> String {
        let marker = match media {
            ImageMedia::Png => "its IEND chunk",
            ImageMedia::Jpeg => "its end-of-image marker (FF D9)",
        };
        match self {
            Self::Unfinished => format!("stops before {marker}: the file is cut"),
            Self::Padded { extra } => format!(
                "has {extra} {} after {marker}",
                if extra == 1 { "byte" } else { "bytes" }
            ),
        }
    }
}

const PNG_IEND_CRC: [u8; 4] = [0xae, 0x42, 0x60, 0x82];

pub(super) fn ending(bytes: &[u8], media: ImageMedia) -> Result<(), Ending> {
    match media {
        ImageMedia::Png => png_ending(bytes),
        ImageMedia::Jpeg => jpeg_ending(bytes),
    }
}

pub(super) fn dimensions(bytes: &[u8], media: ImageMedia) -> Result<(u32, u32), Damage> {
    let (width, height) = match media {
        ImageMedia::Png => png(bytes)?,
        ImageMedia::Jpeg => jpeg(bytes)?,
    };
    if width == 0 || height == 0 {
        return Err(Damage::ZeroSize);
    }
    Ok((width, height))
}

fn field<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    let end = at.checked_add(N)?;
    bytes.get(at..end)?.try_into().ok()
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(field(bytes, at)?))
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(field(bytes, at)?))
}

fn png(bytes: &[u8]) -> Result<(u32, u32), Damage> {
    let length = be32(bytes, 8).ok_or(Damage::Truncated)?;
    let kind = bytes.get(12..16).ok_or(Damage::Truncated)?;
    if length != 13 || kind != b"IHDR" {
        return Err(Damage::NoIhdr);
    }
    let width = be32(bytes, 16).ok_or(Damage::Truncated)?;
    let height = be32(bytes, 20).ok_or(Damage::Truncated)?;
    Ok((width, height))
}

fn png_ending(bytes: &[u8]) -> Result<(), Ending> {
    let mut at: usize = 8;
    loop {
        let length = usize::try_from(be32(bytes, at).ok_or(Ending::Unfinished)?)
            .map_err(|_| Ending::Unfinished)?;
        let kind_at = at.checked_add(4).ok_or(Ending::Unfinished)?;
        let kind = bytes
            .get(kind_at..kind_at.saturating_add(4))
            .ok_or(Ending::Unfinished)?;
        let data_at = kind_at.saturating_add(4);
        let crc_at = data_at.checked_add(length).ok_or(Ending::Unfinished)?;
        let end = crc_at.checked_add(4).ok_or(Ending::Unfinished)?;
        let crc = bytes.get(crc_at..end).ok_or(Ending::Unfinished)?;
        if kind == b"IEND" {
            if length != 0 || crc != PNG_IEND_CRC {
                return Err(Ending::Unfinished);
            }
            return match bytes.len().checked_sub(end) {
                Some(0) => Ok(()),
                Some(extra) => Err(Ending::Padded { extra }),
                None => Err(Ending::Unfinished),
            };
        }
        at = end;
    }
}

fn jpeg_ending(bytes: &[u8]) -> Result<(), Ending> {
    let mut at: usize = 2;
    loop {
        if bytes.get(at) != Some(&0xff) {
            return Err(Ending::Unfinished);
        }
        while bytes.get(at) == Some(&0xff) {
            at = at.checked_add(1).ok_or(Ending::Unfinished)?;
        }
        let code = *bytes.get(at).ok_or(Ending::Unfinished)?;
        at = at.checked_add(1).ok_or(Ending::Unfinished)?;
        match code {
            0xd9 => {
                return match bytes.len().checked_sub(at) {
                    Some(0) => Ok(()),
                    Some(extra) => Err(Ending::Padded { extra }),
                    None => Err(Ending::Unfinished),
                };
            }
            0x01 | 0xd0..=0xd8 => {}
            0x00 => return Err(Ending::Unfinished),
            code => {
                let length = usize::from(be16(bytes, at).ok_or(Ending::Unfinished)?);
                if length < 2 {
                    return Err(Ending::Unfinished);
                }
                at = at.checked_add(length).ok_or(Ending::Unfinished)?;
                if code == 0xda {
                    at = next_marker(bytes, at).ok_or(Ending::Unfinished)?;
                }
            }
        }
    }
}

fn next_marker(bytes: &[u8], from: usize) -> Option<usize> {
    let mut at = from;
    loop {
        let found = at.checked_add(bytes.get(at..)?.iter().position(|&byte| byte == 0xff)?)?;
        match bytes.get(found.checked_add(1)?)? {
            0x00 | 0xd0..=0xd7 => at = found.checked_add(2)?,
            _ => return Some(found),
        }
    }
}

fn jpeg(bytes: &[u8]) -> Result<(u32, u32), Damage> {
    let mut at: usize = 2;
    loop {
        if bytes.get(at).ok_or(Damage::Truncated)? != &0xff {
            return Err(Damage::BadMarker);
        }
        while bytes.get(at) == Some(&0xff) {
            at = at.checked_add(1).ok_or(Damage::Truncated)?;
        }
        let code = *bytes.get(at).ok_or(Damage::Truncated)?;
        at = at.checked_add(1).ok_or(Damage::Truncated)?;
        match code {
            0x01 | 0xd0..=0xd7 => {}
            0x00 | 0xd8 | 0xd9 | 0xda => return Err(Damage::NoFrame),
            code => {
                let length = usize::from(be16(bytes, at).ok_or(Damage::Truncated)?);
                if length < 2 {
                    return Err(Damage::BadMarker);
                }
                if is_frame(code) {
                    let height = be16(bytes, at.saturating_add(3)).ok_or(Damage::Truncated)?;
                    let width = be16(bytes, at.saturating_add(5)).ok_or(Damage::Truncated)?;
                    if length < 8 {
                        return Err(Damage::BadMarker);
                    }
                    return Ok((u32::from(width), u32::from(height)));
                }
                at = at.checked_add(length).ok_or(Damage::Truncated)?;
            }
        }
    }
}

const fn is_frame(code: u8) -> bool {
    matches!(code, 0xc0..=0xcf) && !matches!(code, 0xc4 | 0xc8 | 0xcc)
}

#[cfg(test)]
mod tests;
