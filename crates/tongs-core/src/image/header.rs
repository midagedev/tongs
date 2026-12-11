//! Reading an image's kind and size from its first bytes, without decoding it: the first bytes name the format (a png or
//! a jpeg by its magic, any other by its structure, [`sniff`]), a PNG's `IHDR` and a JPEG's start-of-frame marker give the
//! dimensions. The end of the file is read too, by walking the PNG's chunks and the JPEG's marker segments without
//! decoding them, so a file that is cut or has bytes after its end marker is an [`Ending`]. Nothing here allocates,
//! indexes or panics: every read is a `get`, and a short or wrong input is a [`Damage`] or an [`Ending`].

use super::ImageMedia;

/// The eight bytes every PNG file starts with (PNG specification §5.2).
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// The first block of a GIF after its header and screen descriptor is an extension (`0x21`), an image (`0x2c`) or the
/// trailer (`0x3b`) (the `GIF89a` specification, appendix B).
const GIF_BLOCKS: [u8; 3] = [0x21, 0x2c, 0x3b];

/// The first chunk of a WebP file is a lossy (`VP8 `), a lossless (`VP8L`) or an extended (`VP8X`) one (WebP container
/// specification, "RIFF file format").
const WEBP_FIRST_CHUNKS: [&[u8; 4]; 3] = [b"VP8 ", b"VP8L", b"VP8X"];

/// The sizes of a BMP's DIB header, which follows the 14-byte file header and starts with its own size: the OS/2 core
/// header (12), its short and long 2.x forms (16, 64) and the Windows `BITMAPINFOHEADER` (40), its two undocumented
/// extensions (52, 56), `BITMAPV4HEADER` (108) and `BITMAPV5HEADER` (124) (Microsoft's bitmap storage documentation).
const BMP_DIB_SIZES: [u32; 8] = [12, 16, 40, 52, 56, 64, 108, 124];

/// The length of a BMP's file header: `BM`, the file size, two reserved 16-bit fields and the pixel data's offset.
const BMP_FILE_HEADER: u32 = 14;

/// A format tongs knows by the structure of its first bytes and does not send.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// `RIFF....WEBP` and a first chunk that is a WebP one.
    Webp,
    /// `GIF87a` or `GIF89a`, a screen descriptor and a first block.
    Gif,
    /// `BM`, a file header whose reserved fields are zero and a DIB header of a size that exists.
    Bmp,
}

impl Format {
    /// The format's name, as an error says it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
        }
    }
}

/// What a file's first bytes say it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sniffed {
    /// A format tongs sends.
    Sendable(ImageMedia),
    /// A format tongs recognises and does not send.
    Other(Format),
    /// Not an image tongs knows.
    NotAnImage,
}

/// Names the format of `bytes` by its first bytes, never by a file name.
///
/// A magic of two ASCII letters names no image: a text file starts with `BM25 scores` as easily as a bitmap starts with
/// `BM`. The bytes that decide are the ones a format fixes, and a file the text path would have read must never be
/// refused as an image on a sniff. The evidence each format needs, in bytes the file must have, and why none of it is
/// a text file's:
///
/// | format | evidence | what a text file would have to be |
/// |---|---|---|
/// | png | 8: `89 50 4E 47 0D 0A 1A 0A` | not UTF-8 (`0x89` cannot start a character), so the text path refuses it as not text |
/// | jpeg | 3: `FF D8 FF` | not UTF-8 (`0xFF` is in no character), so the text path refuses it too |
/// | gif | 14 or more: `GIF87a`/`GIF89a`, the 7-byte screen descriptor, the colour table its flags announce, and a first block that is `21`, `2C` or `3B` | `GIF89a` and then bytes that make a block |
/// | webp | 16, of which 12 are fixed: `RIFF`, a size (free), `WEBP`, and a first chunk that is `VP8 `, `VP8L` or `VP8X` | `RIFF`, any four bytes, `WEBPVP8 ` |
/// | bmp | 18, of which 14 are constrained: `BM`, the file size (free), two reserved fields that are zero, the pixel data's offset (no smaller than the two headers) and a DIB header size that exists | `BM`, four NUL bytes and a header size: a NUL is no text |
///
/// The two sendable formats are decided by their magic alone because a file that starts so is no text. A format tongs
/// does not send is [`Sniffed::Other`] only past its structure; a file that starts with the letters and has nothing
/// more is [`Sniffed::NotAnImage`], and the caller goes on as it would for any file (the text path decides by its own
/// limits). A bitmap, gif or webp written as its specification says has all of these bytes; a file that starts like
/// one and does not is whatever the text path makes of it: text, or a file that is not text.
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

/// A little-endian `u32` at `at`.
fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(field(bytes, at)?))
}

/// A GIF: the version, the 7-byte logical screen descriptor (width, height, a flag byte that says whether a global colour
/// table of `3 << (n + 1)` bytes follows and how large it is, a background index, an aspect ratio), the table, and then a
/// block that starts with one of the three bytes a block can start with.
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

/// A WebP: `RIFF`, the size, `WEBP`, and the first chunk's name.
fn is_webp(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF")
        && bytes.get(8..12) == Some(b"WEBP".as_slice())
        && bytes.get(12..16).is_some_and(|chunk| {
            WEBP_FIRST_CHUNKS
                .iter()
                .any(|name| name.as_slice() == chunk)
        })
}

/// A BMP: `BM`, then the file header's two reserved fields, which are zero, the offset of the pixel data, which cannot be
/// before the end of the DIB header that comes next, and that header's size, which is one that exists.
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

/// Why a header could not be read: what was missing or wrong, for the error's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Damage {
    /// The file ends inside the header.
    Truncated,
    /// The PNG's first chunk is not an `IHDR` of 13 bytes.
    NoIhdr,
    /// A JPEG marker segment is malformed: no marker where one is due, or a length that cannot hold its own bytes.
    BadMarker,
    /// The scan or the end of the image comes before any start-of-frame marker.
    NoFrame,
    /// The header gives a width or a height of zero.
    ZeroSize,
}

impl Damage {
    /// What was wrong, in words.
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

/// How a file whose header reads fails to end where its format ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ending {
    /// The file stops before the format's end marker (a PNG's `IEND` chunk, a JPEG's end-of-image marker), or a chunk or
    /// segment on the way to it cannot be walked: the file is cut, as a screenshot half written is.
    Unfinished,
    /// The end marker is there and `extra` bytes follow it. A png with any is refused; a jpeg with some is sent as it is.
    Padded {
        /// How many bytes follow the end marker.
        extra: usize,
    },
}

impl Ending {
    /// What is wrong with the end of a file read as `media`, in words that follow the format's name: `the png stops
    /// before its IEND chunk`.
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

/// The four bytes after an `IEND` chunk's type: its CRC, which is that of the four letters `IEND` alone because the
/// chunk holds no data (PNG specification §11.2.5, whose example chunk is `00 00 00 00 49 45 4E 44 AE 42 60 82`).
const PNG_IEND_CRC: [u8; 4] = [0xae, 0x42, 0x60, 0x82];

/// Whether `bytes`, read as `media`, ends with the format's end marker and nothing after it.
pub(super) fn ending(bytes: &[u8], media: ImageMedia) -> Result<(), Ending> {
    match media {
        ImageMedia::Png => png_ending(bytes),
        ImageMedia::Jpeg => jpeg_ending(bytes),
    }
}

/// The width and height of `bytes`, read as `media`.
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

/// The `N` bytes at `at`, or nothing when the file ends before they do: the one read the integer readers share.
fn field<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    let end = at.checked_add(N)?;
    bytes.get(at..end)?.try_into().ok()
}

/// A big-endian `u32` at `at`.
fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(field(bytes, at)?))
}

/// A big-endian `u16` at `at`.
fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(field(bytes, at)?))
}

/// A PNG's size: the magic, then the first chunk, which must be the 13-byte `IHDR` whose first eight bytes are the
/// width and the height (PNG specification §11.2.2).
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

/// Walks a PNG's chunks (length, type, data, CRC) from the one after the magic to the `IEND` chunk, which must hold no
/// data and carry its fixed CRC, and must be the last bytes of the file. The CRCs of the other chunks are not checked:
/// this finds where the file ends, and does not decode it.
fn png_ending(bytes: &[u8]) -> Result<(), Ending> {
    let mut at: usize = 8;
    loop {
        let length = usize::try_from(be32(bytes, at).ok_or(Ending::Unfinished)?)
            .map_err(|_| Ending::Unfinished)?;
        let kind_at = at.checked_add(4).ok_or(Ending::Unfinished)?;
        let kind = bytes
            .get(kind_at..kind_at.saturating_add(4))
            .ok_or(Ending::Unfinished)?;
        // The chunk's data and its CRC follow its type.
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

/// Walks a JPEG's marker segments from the start of image to the end-of-image marker, and into the entropy-coded data
/// after each start-of-scan only far enough to find the next marker (a stuffed `FF 00`, a restart marker and a fill
/// byte are data, not markers); the end-of-image marker must be the last two bytes of the file. A segment inside
/// another (an embedded thumbnail in an `APPn`) is skipped by its length, so its own end-of-image does not count.
fn jpeg_ending(bytes: &[u8]) -> Result<(), Ending> {
    let mut at: usize = 2;
    loop {
        if bytes.get(at) != Some(&0xff) {
            return Err(Ending::Unfinished);
        }
        // Any number of 0xff fill bytes may come before the marker's code.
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
            // TEM, RSTn and a second SOI: markers with no segment.
            0x01 | 0xd0..=0xd8 => {}
            // A stuffed zero outside the scan is no marker.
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

/// The place of the first marker at or after `from`: a `0xff` that is not followed by a zero (a stuffed byte) or by a
/// restart marker, which belong to the entropy-coded data before it.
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

/// A JPEG's size: the marker segments are walked from the start of image to the first start-of-frame (`SOF0` to
/// `SOF15` but `DHT`, `JPG` and `DAC`), baseline and progressive alike; the frame holds the height then the width as
/// 16-bit numbers (ITU T.81 B.2.2). The walk stops before the entropy-coded data, so it reads headers only.
fn jpeg(bytes: &[u8]) -> Result<(u32, u32), Damage> {
    let mut at: usize = 2;
    loop {
        if bytes.get(at).ok_or(Damage::Truncated)? != &0xff {
            return Err(Damage::BadMarker);
        }
        // Any number of 0xff fill bytes may come before the marker's code.
        while bytes.get(at) == Some(&0xff) {
            at = at.checked_add(1).ok_or(Damage::Truncated)?;
        }
        let code = *bytes.get(at).ok_or(Damage::Truncated)?;
        at = at.checked_add(1).ok_or(Damage::Truncated)?;
        match code {
            // TEM, RSTn: markers with no segment.
            0x01 | 0xd0..=0xd7 => {}
            // A second SOI, a stuffed zero or EOI where a segment is due, and the scan: no frame came first.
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

/// Whether marker `code` starts a frame: `SOF0` to `SOF15`, less `DHT` (`0xc4`), `JPG` (`0xc8`) and `DAC` (`0xcc`).
const fn is_frame(code: u8) -> bool {
    matches!(code, 0xc0..=0xcf) && !matches!(code, 0xc4 | 0xc8 | 0xcc)
}

#[cfg(test)]
mod tests;
