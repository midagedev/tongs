//! Images (the vision design, stage R1a): what an image is before it may be sent, how the journal names one, and the
//! bytes a request carries.
//!
//! An image comes into being one way: [`CheckedImage::check`] sniffs the format by its first bytes, reads the
//! dimensions from the header without decoding, refuses what is over the bounds ([`ImageLimits`]), and walks the file to
//! its end marker (a file that is cut is refused: [`ImageError::NotWhole`], and so is a png with bytes after its `IEND`
//! chunk; a jpeg may have more after its end-of-image marker, and is sent as it is). There is no other constructor, so a
//! value of the type has passed every check and nothing checks it again (R8). Only png and jpeg are sent; webp, gif and
//! bmp are recognised by their structure and refused by name ([`ImageError::UnsupportedFormat`]).
//!
//! The journal never holds image bytes. An entry holds an [`ImageRef`] (a tool entry's [`ToolImage`] adds the label the
//! model reads before the image), and the bytes sit in a content-addressed blob file named by their SHA-256
//! ([`BlobHash`], [`crate::store::BlobStore`]). The bytes a request carries come from an [`ImageSource`], which hands
//! one out ([`SentImage`]) only for a hash it holds the bytes of and whose size and hash it has checked: the same
//! journal line is sent as the same bytes whenever the blob is there, and as a named [`ImageUnavailable`] when it is
//! not, never as a stand-in.

mod base64;
mod header;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

pub(crate) use base64::encode_into as base64_into;
pub use header::{Damage, Ending, Format, Sniffed, sniff};

use crate::hex::hex_type;
use crate::units::Bytes;

/// The longest side an image may have, in pixels.
// PIN(2026-12-11): 2048 px, the long-side bound the vision design takes from Codex (`MAX_DIMENSION: u32 = 2048`,
// `utils/image/src/lib.rs`, design §b "한도"); a design value, not measured here. tongs refuses what is larger instead of
// resizing it (design §e, decision 4: no image crate).
pub const MAX_SIDE: u32 = 2048;

/// The most bytes an image file may have.
// PIN(2026-12-11): 3.75 MiB = 3 932 160 B, derived: the base64 form of an image must fit in 5 MiB, the bound opencode
// puts on it (`maxBase64Bytes: 5 * 1024 * 1024`, `packages/core/src/image.ts`, design §b "한도"), and base64 writes
// four characters for three bytes, so 5 MiB * 3 / 4.
pub const MAX_BYTES: Bytes = Bytes::new(3_932_160);

/// How many bytes from the start of a file the `read` tool looks at to say what an image too large to read whole is.
// PIN(2026-12-11): 1 MiB = 1 048 576 B, derived and not measured on real files: a png's size is in its first 33 bytes,
// and a jpeg's frame header comes after its marker segments. A segment is its two marker bytes and a 16-bit length that
// counts itself and its data, so at most 2 + 65 535 = 65 537 B (ITU T.81 B.1.1.4); the head must hold the start-of-image
// marker (2 B), the segments before the frame, and the first 9 B of the frame header (its marker, length, precision,
// height and width). Fifteen segments of the largest size fit: 2 + 15 × 65 537 + 9 = 983 066 B. A sixteenth does not:
// 2 + 16 × 65 537 + 9 = 1 048 603 B, 27 B over. A file whose header is not within the head is not described by it, and is
// refused as any file over the read limit is.
pub const HEAD_BYTES: Bytes = Bytes::new(1024 * 1024);

/// The most images one request carries.
// PIN(2026-12-11): 20, the bound Anthropic's documentation puts on a request ("keep the request to 20 or fewer image and
// document blocks", the vision design §b "한도"); a design value, not measured here. A call whose images would take the
// request past it is answered by name (`too_many_images`) and its images are not kept; the chat's compaction policy arms at
// this many images on the path; and [`HELD_BYTES`] derives from it.
pub const IMAGES_PER_REQUEST: usize = 20;

/// The most bytes of image one request carries, counting each image once: the bound a session's held bytes return to
/// after an append that adds an image or moves the head, and after a move of the head that is refused. Between those a
/// session holds more, at most 2 × this (see the PIN).
// PIN(2026-12-12): 78 643 200 B = [`IMAGES_PER_REQUEST`] × [`MAX_BYTES`], derived: the image bytes one request carries
// when it holds the most images of the largest size, so a request that keeps the count bound always fits. A request whose
// images are over it is not held and is refused by name ([`Unavailability::OverBound`]). It is the bound of one request,
// not of a session at every moment. After an append that adds an image or moves the head, at a settle, and when a move of
// the head is refused, the images of other branches are let go, oldest first, until at most this is held
// ([`crate::journal::Journal::append`], [`crate::journal::Journal::settle`],
// [`crate::journal::Journal::release_refused_move`]). Between those, two things hold more, and the second comes on top of
// at most this:
// (1) a head move: [`crate::journal::Journal::load_path_images`] keeps the images of the request it moves to and of the
// one it moves from, each at most this, so at most 2 × this until the line that moves the head is appended. When the move
// is refused (the path cannot be sent, nothing was written, the head has not moved) the session lets go of what the move
// read at once, down to this. Before this re-pin a refusal left both held until the next such append or settle, and the
// next call's images came on top: 3 × this less what the request carries;
// (2) a call's images, from the write of their blobs until its `tool` entry is appended:
// [`crate::journal::Journal::check_room`] admits them only while they, counted together and before the first blob is
// written, and the request's carry at most this, so they are at most this less what the request carries. Only one call's
// images are pending at a time (the calls of one answer are answered one at a time, and each call's `tool` entry, which
// puts its images on the path, is appended before the next call's images are judged), and a head does not move while a
// run is on, so every move has ended, made or refused, and left at most this held before a call's images are pending: they
// come on top of at most this.
// So a session holds at most 2 × this = 157 286 400 B of file bytes [d]: the move's reading (1) is that much, and a call's
// images with the request they join (2) at most this plus this less what the request carries. The one case this does not
// cover is a move whose future is dropped between its reading and its line by a host that goes on with the session (the
// chat drops one only at quit, where the process ends): what it read stays held until the next append that adds an image
// or moves the head. The base64 a closed message holds
// for each of its images ([`crate::projection::Projection`]) is not counted here: it is the request's own bytes, 4/3 of
// the file's, so a request at the bound holds 78 643 200 B of blobs and up to 104 857 600 B of base64, 183 500 800 B
// together, 7/3 of the file bytes [d].
pub const HELD_BYTES: Bytes = Bytes::new(MAX_BYTES.get() * 20);

hex_type!(
    /// The SHA-256 of an image's bytes: the name of its blob file and the key of its [`ImageRef`].
    BlobHash,
    32,
    "blob hash"
);

impl BlobHash {
    /// The SHA-256 of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash = [0u8; 32];
        for (slot, byte) in hash.iter_mut().zip(digest(&SHA256, bytes).as_ref()) {
            *slot = *byte;
        }
        Self::from_bytes(hash)
    }
}

/// An image format tongs sends, as the journal and the wire name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ImageMedia {
    /// `image/png`.
    #[serde(rename = "image/png")]
    Png,
    /// `image/jpeg`.
    #[serde(rename = "image/jpeg")]
    Jpeg,
}

impl ImageMedia {
    /// The media type, as a data URL and a journal line write it.
    #[must_use]
    pub const fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    /// The format's short name, as a label says it: `png` or `jpeg`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
}

/// The bounds an image is checked against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLimits {
    /// The longest side, in pixels.
    pub max_side: u32,
    /// The most bytes of the file.
    pub max_bytes: Bytes,
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self {
            max_side: MAX_SIDE,
            max_bytes: MAX_BYTES,
        }
    }
}

impl ImageLimits {
    /// No bound at all: what a check uses to read the size of an image it will not send (a blind engine is told how big
    /// the file is, whatever its size).
    #[must_use]
    pub const fn none() -> Self {
        Self {
            max_side: u32::MAX,
            max_bytes: Bytes::new(u64::MAX),
        }
    }
}

/// Why bytes are not an image tongs sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    /// The first bytes name no image format tongs knows.
    NotAnImage,
    /// A format tongs knows and does not send.
    UnsupportedFormat {
        /// The format.
        format: Format,
    },
    /// Over a bound.
    TooLarge {
        /// The width, in pixels.
        width: u32,
        /// The height, in pixels.
        height: u32,
        /// The file's size.
        bytes: Bytes,
        /// The bound on a side.
        max_side: u32,
        /// The bound on the file.
        max_bytes: Bytes,
    },
    /// The format is right and its header cannot be read.
    HeaderDamaged {
        /// The format the magic bytes named.
        media: ImageMedia,
        /// What was wrong.
        damage: Damage,
    },
    /// The header reads and the file does not end where its format ends: it is cut (a screenshot half written), or, for a
    /// png, bytes follow its end chunk. A jpeg with bytes after its end-of-image marker is not this error.
    NotWhole {
        /// The format the magic bytes named.
        media: ImageMedia,
        /// How the end is wrong.
        ending: Ending,
    },
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnImage => f.write_str(
                "not_an_image: the bytes are not a png or a jpeg image — pass the file of an image",
            ),
            Self::UnsupportedFormat { format } => write!(
                f,
                "unsupported_image_format: the image is {}; tongs sends png and jpeg — convert it with a shell command and read the copy",
                format.name()
            ),
            Self::TooLarge {
                width,
                height,
                bytes,
                max_side,
                max_bytes,
            } => write!(
                f,
                "image_too_large: the image is {width}×{height}, {}; the bound is {max_side} px a side and {} — make a smaller copy with a shell command and read it",
                SizeText(*bytes),
                SizeText(*max_bytes)
            ),
            Self::HeaderDamaged { media, damage } => write!(
                f,
                "image_header_damaged: the {} header is unreadable: {} — the file is cut or damaged; read a whole copy",
                media.name(),
                damage.describe()
            ),
            Self::NotWhole { media, ending } => write!(
                f,
                "image_not_whole: the {} {} — save a whole copy of the image and read that",
                media.name(),
                ending.describe(*media)
            ),
        }
    }
}

impl std::error::Error for ImageError {}

/// A size as a person reads it: bytes below a KiB, else KiB or MiB with up to two decimals.
pub struct SizeText(pub Bytes);

impl fmt::Display for SizeText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const KIB: u64 = 1024;
        const MIB: u64 = 1024 * 1024;
        let bytes = self.0.get();
        let (unit, whole) = if bytes >= MIB {
            ("MiB", MIB)
        } else if bytes >= KIB {
            ("KiB", KIB)
        } else {
            return write!(f, "{bytes} B");
        };
        let hundredths = bytes.saturating_mul(100) / whole;
        let (units, fraction) = (hundredths / 100, hundredths % 100);
        match (fraction, fraction % 10) {
            (0, _) => write!(f, "{units} {unit}"),
            (_, 0) => write!(f, "{units}.{} {unit}", fraction / 10),
            (_, _) => write!(f, "{units}.{fraction:02} {unit}"),
        }
    }
}

/// An image that passed every check: a known format, a readable header, and sizes inside the bounds. Only
/// [`CheckedImage::check`] makes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedImage {
    /// The file's bytes.
    bytes: Arc<[u8]>,
    /// The format.
    media: ImageMedia,
    /// The width, in pixels.
    width: u32,
    /// The height, in pixels.
    height: u32,
    /// The SHA-256 of `bytes`.
    sha256: BlobHash,
}

impl CheckedImage {
    /// Checks `bytes` against `limits` and, when they pass, takes them.
    ///
    /// The bounds are judged before the end of the file, so a file over them says [`ImageError::TooLarge`] however it
    /// ends. A jpeg that ends with its end-of-image marker and has more bytes after it (a multi-picture file, a motion
    /// photo: ITU T.81 B.2.1 asks of the image only that it end with that marker) is accepted, and **the bytes are the
    /// file as it is**: nothing after the marker is cut, so the file's whole length counts against `limits.max_bytes`,
    /// and a file whose first picture alone would fit is [`ImageError::TooLarge`] when the trailer takes it over. A png
    /// is stricter: PNG 3rd edition §15.3.1 says no chunk or other content follows `IEND`, so bytes after it are
    /// [`ImageError::NotWhole`].
    ///
    /// # Errors
    ///
    /// [`ImageError::NotAnImage`] and [`ImageError::UnsupportedFormat`] from the first bytes;
    /// [`ImageError::HeaderDamaged`] when the dimensions cannot be read; [`ImageError::TooLarge`] when a side or the file
    /// is over its bound; [`ImageError::NotWhole`] when the file is cut, or is a png with bytes after its end chunk.
    pub fn check(bytes: Vec<u8>, limits: &ImageLimits) -> Result<Self, ImageError> {
        let media = match sniff(&bytes) {
            Sniffed::Sendable(media) => media,
            Sniffed::Other(format) => return Err(ImageError::UnsupportedFormat { format }),
            Sniffed::NotAnImage => return Err(ImageError::NotAnImage),
        };
        let (width, height) = header::dimensions(&bytes, media)
            .map_err(|damage| ImageError::HeaderDamaged { media, damage })?;
        if let Some(refused) = too_large(width, height, Bytes::of_len(bytes.len()), limits) {
            return Err(refused);
        }
        match (media, header::ending(&bytes, media)) {
            (_, Ok(())) | (ImageMedia::Jpeg, Err(Ending::Padded { .. })) => {}
            (media, Err(ending)) => return Err(ImageError::NotWhole { media, ending }),
        }
        Ok(Self {
            sha256: BlobHash::of(&bytes),
            bytes: Arc::from(bytes),
            media,
            width,
            height,
        })
    }

    /// The file's bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The file's bytes, shared: what a blocking write takes without copying them.
    pub(crate) fn shared(&self) -> Arc<[u8]> {
        Arc::clone(&self.bytes)
    }

    /// The format.
    #[must_use]
    pub const fn media(&self) -> ImageMedia {
        self.media
    }

    /// The width, in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// The height, in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The SHA-256 of the bytes: the name of the blob.
    #[must_use]
    pub const fn sha256(&self) -> BlobHash {
        self.sha256
    }

    /// What a journal line records of the image.
    #[must_use]
    pub fn image_ref(&self) -> ImageRef {
        ImageRef {
            sha256: self.sha256,
            media: self.media,
            bytes: Bytes::of_len(self.bytes.len()),
            width: self.width,
            height: self.height,
        }
    }
}

/// What the first bytes of an image file and the file's length say of it: the format, the size in pixels and the length.
/// For a file too large to read whole, which is refused or described by these alone: the bytes behind the header are
/// never read. Only [`ImageHead::read`] makes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageHead {
    /// The format.
    media: ImageMedia,
    /// The width, in pixels.
    width: u32,
    /// The height, in pixels.
    height: u32,
    /// The file's length, from the file system and not from the bytes read.
    bytes: Bytes,
}

impl ImageHead {
    /// Reads the format and the size from `head`, the first bytes of a file `bytes` long.
    ///
    /// `Ok(None)` is no statement: the bytes are not an image tongs knows (a file that only starts with the letters of
    /// a format has not the structure of one, [`sniff`]), or `head` ends before the header does (a jpeg whose frame
    /// header lies past it), and the caller goes on as it would for any file.
    ///
    /// # Errors
    ///
    /// [`ImageError::UnsupportedFormat`] for a format tongs recognises and does not send: a statement about the file's
    /// first bytes, of which the caller makes what it will (the `read` tool hands a file within its read limit to the
    /// text path, and refuses by name one that is over it and not text).
    pub fn read(head: &[u8], bytes: Bytes) -> Result<Option<Self>, ImageError> {
        let media = match sniff(head) {
            Sniffed::Sendable(media) => media,
            Sniffed::Other(format) => return Err(ImageError::UnsupportedFormat { format }),
            Sniffed::NotAnImage => return Ok(None),
        };
        Ok(header::dimensions(head, media)
            .ok()
            .map(|(width, height)| Self {
                media,
                width,
                height,
                bytes,
            }))
    }

    /// Why the image may not be sent under `limits`: [`ImageError::TooLarge`] when a side or the file is over its bound,
    /// the refusal [`CheckedImage::check`] gives the whole file.
    #[must_use]
    pub fn refusal(&self, limits: &ImageLimits) -> Option<ImageError> {
        too_large(self.width, self.height, self.bytes, limits)
    }

    /// The format.
    #[must_use]
    pub const fn media(&self) -> ImageMedia {
        self.media
    }

    /// The width, in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// The height, in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The file's length.
    #[must_use]
    pub const fn bytes(&self) -> Bytes {
        self.bytes
    }
}

/// The refusal for an image `width` × `height` of `size` bytes that is over a bound of `limits`: the one place that says so.
fn too_large(width: u32, height: u32, size: Bytes, limits: &ImageLimits) -> Option<ImageError> {
    (width.max(height) > limits.max_side || size > limits.max_bytes).then_some(
        ImageError::TooLarge {
            width,
            height,
            bytes: size,
            max_side: limits.max_side,
            max_bytes: limits.max_bytes,
        },
    )
}

/// Why a request has no room for more images: the one rule behind the `too_many_images` refusal. It holds with or
/// without a `context` configured, and it is checked before an image's blob is written, so a refused image leaves nothing
/// behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImagesFull {
    /// The request carries [`IMAGES_PER_REQUEST`] images already (each time an image is named counts, so a file read
    /// twice is two).
    #[error(
        "the request already carries {carried} images and one request carries at most {limit}, so the images this call returned were not kept"
    )]
    Count {
        /// The images the request carries.
        carried: usize,
        /// [`IMAGES_PER_REQUEST`].
        limit: usize,
    },
    /// The request's images and the new ones would be over the bytes one request carries ([`HELD_BYTES`]); the count bound
    /// keeps a request of images within [`MAX_BYTES`] each under it, so this is a request of images that are larger than
    /// that bound, which only a host's own limits make.
    #[error(
        "the request's images are {carried} and the ones this call returned are {adding} more, past the {limit} a request carries"
    )]
    Bytes {
        /// The bytes of the request's images, each blob once.
        carried: Bytes,
        /// The bytes of the new blobs.
        adding: Bytes,
        /// [`HELD_BYTES`].
        limit: Bytes,
    },
}

impl ImagesFull {
    /// What to do about it, as the sentence after the dash of the refusal: only what can succeed in the state that
    /// refused. A compaction keeps the last turn whole and frees the images before it, so the images this turn read stay
    /// until a later turn has begun (measured: after twenty reads in one turn `/compact` answers `nothing_to_compact`;
    /// after one more message it makes room); branching back before an image drops it at once.
    #[must_use]
    pub const fn next_step(self) -> &'static str {
        "ask the user to send one more message and then run /compact (it keeps the last turn whole, so it frees only the images of earlier turns), or to branch back before an earlier image; then read the image again"
    }
}

/// An image as a journal line names it: where its bytes are (their hash), what they are, and how big. The bytes are
/// in a blob file, never in the journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRef {
    /// The SHA-256 of the bytes, the blob's name.
    pub sha256: BlobHash,
    /// The format.
    pub media: ImageMedia,
    /// The size of the file.
    pub bytes: Bytes,
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
}

/// An image a tool returned, as its `tool` entry records it: the label the model reads before the image (stored as
/// written, never made when a request is rendered), and the [`ImageRef`]'s fields. The fields are written flat so a
/// record with a field this build does not know does not read.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolImage {
    /// The text the model reads before the image.
    pub label: String,
    /// The SHA-256 of the bytes, the blob's name.
    pub sha256: BlobHash,
    /// The format.
    pub media: ImageMedia,
    /// The size of the file.
    pub bytes: Bytes,
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
}

impl ToolImage {
    /// A record of `image` under `label`.
    #[must_use]
    pub fn new(label: impl Into<String>, image: ImageRef) -> Self {
        let ImageRef {
            sha256,
            media,
            bytes,
            width,
            height,
        } = image;
        Self {
            label: label.into(),
            sha256,
            media,
            bytes,
            width,
            height,
        }
    }

    /// The image the record names.
    #[must_use]
    pub const fn image(&self) -> ImageRef {
        ImageRef {
            sha256: self.sha256,
            media: self.media,
            bytes: self.bytes,
            width: self.width,
            height: self.height,
        }
    }
}

/// An image a tool hands back with the label the model reads before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabeledImage {
    /// The text the model reads before the image.
    pub label: String,
    /// The image.
    pub image: CheckedImage,
}

/// Why an image's bytes cannot be had.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unavailability {
    /// The store was asked for the bytes under the hash and found none (or the host keeps no blob files).
    Missing,
    /// Bytes were found and are not the hash's: their SHA-256 or their size differs from what the line records.
    Damaged,
    /// The request the image is in carries more image bytes than one request may ([`HELD_BYTES`]): none of its images
    /// are held, and a request that carries them is refused by name rather than held.
    OverBound,
    /// The blob is there, as far as anything says: this source was not asked for it, or let it go (the oldest of other
    /// branches' images are, past the bound), so its bytes are not held now. A path that is about to be sent reads them
    /// first; a price or an event that meets this reads nothing, and says so.
    NotLoaded,
}

impl Unavailability {
    /// What to do about it, as the sentence after the dash of the refusals that name it.
    #[must_use]
    pub const fn next_step(self) -> &'static str {
        match self {
            Self::Missing | Self::Damaged => {
                "branch from before the entry that names it, or restore its blob file"
            }
            // A compaction renders the turns it summarizes, and cannot render images that are not held, so it is no way
            // out of a request that is over the bound.
            Self::OverBound => {
                "branch from before the entry that names it, or start a new session (a compaction cannot run on images that are not held)"
            }
            Self::NotLoaded => {
                "its bytes were not read from the session's blob files: open the session again, or branch from before the entry that names it"
            }
        }
    }
}

impl fmt::Display for Unavailability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "missing",
            Self::Damaged => "damaged",
            Self::OverBound => "over_bound",
            Self::NotLoaded => "not_loaded",
        })
    }
}

/// An image a request would carry whose bytes cannot be had.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "image_unavailable: the image {sha256} is {why} — a path that holds it cannot be sent; {}",
    why.next_step()
)]
pub struct ImageUnavailable {
    /// The image's hash.
    pub sha256: BlobHash,
    /// Why its bytes cannot be had.
    pub why: Unavailability,
}

/// An image's bytes as a request sends them: they hash to the name the journal gave them and are as long as the line
/// says. Only [`ImageSource::verified`] makes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentImage {
    /// The format, for the data URL.
    media: ImageMedia,
    /// The bytes.
    bytes: Arc<[u8]>,
}

impl SentImage {
    /// The format.
    #[must_use]
    pub const fn media(&self) -> ImageMedia {
        self.media
    }

    /// The bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Appends the image as the wire carries it: `data:<media>;base64,<standard base64, padded>`.
    pub(crate) fn write_data_url(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"data:");
        out.extend_from_slice(self.media.mime().as_bytes());
        out.extend_from_slice(b";base64,");
        base64_into(&self.bytes, out);
    }

    /// The length of [`SentImage::write_data_url`]'s output.
    pub(crate) fn data_url_len(&self) -> usize {
        b"data:;base64,"
            .len()
            .saturating_add(self.media.mime().len())
            .saturating_add(base64::encoded_len(self.bytes.len()))
    }
}

/// What an [`ImageSource`] knows of one hash.
#[derive(Clone, Debug)]
enum Slot {
    /// The bytes, whose SHA-256 is the key, and the order they were taken in (a smaller stamp is older).
    Held(Arc<[u8]>, u64),
    /// They cannot be had.
    Gone(Unavailability),
}

/// The bytes of the images a session's entries name, by hash: what a path's requests are rebuilt from besides its
/// entries. It is filled from images this process checked ([`ImageSource::hold`]) and from blobs a store read
/// ([`ImageSource::offer`], which hashes them itself so a store that does not verify cannot hand over wrong bytes),
/// and a hash that could not be read is recorded as such ([`ImageSource::lose`]). A hash it has never heard of, or let
/// go of, is not loaded: that it has no bytes is not a finding about the blob.
#[derive(Clone, Debug, Default)]
pub struct ImageSource {
    /// What is known of each hash; looked up by key and never walked in an order that reaches a wire (R23).
    slots: BTreeMap<BlobHash, Slot>,
    /// The stamp the next held slot gets: how old a slot is is a number, never a time (R42).
    next: u64,
}

impl ImageSource {
    /// An empty source.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The stamp for a slot taken now.
    fn stamp(&mut self) -> u64 {
        let stamp = self.next;
        self.next = self.next.saturating_add(1);
        stamp
    }

    /// Holds `image`'s bytes under its hash.
    pub fn hold(&mut self, image: &CheckedImage) {
        let stamp = self.stamp();
        self.slots
            .insert(image.sha256(), Slot::Held(Arc::clone(&image.bytes), stamp));
    }

    /// Takes `bytes` a store read for `hash`: held when they hash to `hash`, else recorded damaged. This is where the
    /// hash is checked: a hash held is a hash verified, and it is not checked again while it is held.
    pub fn offer(&mut self, hash: BlobHash, bytes: Vec<u8>) {
        let slot = if BlobHash::of(&bytes) == hash {
            Slot::Held(Arc::from(bytes), self.stamp())
        } else {
            Slot::Gone(Unavailability::Damaged)
        };
        self.slots.insert(hash, slot);
    }

    /// Whether the bytes of `hash` were looked for and could not be had: a hash a path names that is neither held nor
    /// lost is one that was never asked of the store.
    #[must_use]
    pub fn lost(&self, hash: BlobHash) -> bool {
        matches!(self.slots.get(&hash), Some(Slot::Gone(_)))
    }

    /// The bytes held, over every slot.
    #[must_use]
    pub fn held_bytes(&self) -> Bytes {
        self.slots
            .values()
            .map(|slot| match slot {
                Slot::Held(bytes, _) => Bytes::of_len(bytes.len()),
                Slot::Gone(_) => Bytes::new(0),
            })
            .fold(Bytes::new(0), |all, one| {
                Bytes::new(all.get().saturating_add(one.get()))
            })
    }

    /// Lets go of held bytes, oldest first, until at most `budget` bytes are held, never of a hash in `keep`: the
    /// images of the path being projected are the request's and stay whatever the budget says. A hash let go is not
    /// lost: asked for again, the store reads it again and the hash is checked again.
    pub fn trim(&mut self, keep: &[BlobHash], budget: Bytes) {
        let mut held = self.held_bytes().get();
        if held <= budget.get() {
            return;
        }
        let mut candidates: Vec<(u64, BlobHash, u64)> = self
            .slots
            .iter()
            .filter(|(hash, _)| !keep.contains(hash))
            .filter_map(|(hash, slot)| match slot {
                Slot::Held(bytes, stamp) => Some((*stamp, *hash, Bytes::of_len(bytes.len()).get())),
                Slot::Gone(_) => None,
            })
            .collect();
        crate::sort::by(&mut candidates, |a, b| a.0.cmp(&b.0));
        for (_, hash, size) in candidates {
            if held <= budget.get() {
                break;
            }
            self.slots.remove(&hash);
            held = held.saturating_sub(size);
        }
    }

    /// Records that `hash`'s bytes cannot be had, for `why`.
    pub fn lose(&mut self, hash: BlobHash, why: Unavailability) {
        self.slots.insert(hash, Slot::Gone(why));
    }

    /// Whether the bytes of `hash` are held.
    #[must_use]
    pub fn holds(&self, hash: BlobHash) -> bool {
        matches!(self.slots.get(&hash), Some(Slot::Held(..)))
    }

    /// The bytes `image` names, for a request.
    ///
    /// # Errors
    ///
    /// [`ImageUnavailable`] with [`Unavailability::NotLoaded`] for a hash nothing was held or recorded for (never asked of
    /// the store, or let go), with [`Unavailability::Missing`] for one the store looked for and did not find, and with
    /// [`Unavailability::Damaged`] for one a store could not give whole, or whose held bytes are not as long as the
    /// line says.
    pub fn verified(&self, image: &ImageRef) -> Result<SentImage, ImageUnavailable> {
        let unavailable = |why| ImageUnavailable {
            sha256: image.sha256,
            why,
        };
        match self.slots.get(&image.sha256) {
            None => Err(unavailable(Unavailability::NotLoaded)),
            Some(Slot::Gone(why)) => Err(unavailable(*why)),
            Some(Slot::Held(bytes, _)) if Bytes::of_len(bytes.len()) != image.bytes => {
                Err(unavailable(Unavailability::Damaged))
            }
            Some(Slot::Held(bytes, _)) => Ok(SentImage {
                media: image.media,
                bytes: Arc::clone(bytes),
            }),
        }
    }
}

#[cfg(test)]
mod tests;
