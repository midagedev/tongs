mod base64;
mod header;
mod room;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

pub(crate) use base64::encode_into as base64_into;
pub use header::{Damage, Ending, Format, Sniffed, sniff};

use crate::hex::hex_type;
use crate::units::Bytes;

pub use room::{IMAGES_KEPT, images_carried};
pub(crate) use room::{ImageRoom, LET_GO_NOTE, images_of};

// PIN(2026-12-11): 2048 px, the long-side bound the vision design takes from Codex (`MAX_DIMENSION: u32 = 2048`,
// `utils/image/src/lib.rs`, design §b "한도"); a design value, not measured here. tongs refuses what is larger instead of
// resizing it (design §e, decision 4: no image crate).
pub const MAX_SIDE: u32 = 2048;

// PIN(2026-12-11): 3.75 MiB = 3 932 160 B, derived: the base64 form of an image must fit in 5 MiB, the bound opencode
// puts on it (`maxBase64Bytes: 5 * 1024 * 1024`, `packages/core/src/image.ts`, design §b "한도"), and base64 writes
// four characters for three bytes, so 5 MiB * 3 / 4.
pub const MAX_BYTES: Bytes = Bytes::new(3_932_160);

// PIN(2026-12-11): 1 MiB = 1 048 576 B, derived and not measured on real files: a png's size is in its first 33 bytes,
// and a jpeg's frame header comes after its marker segments. A segment is its two marker bytes and a 16-bit length that
// counts itself and its data, so at most 2 + 65 535 = 65 537 B (ITU T.81 B.1.1.4); the head must hold the start-of-image
// marker (2 B), the segments before the frame, and the first 9 B of the frame header (its marker, length, precision,
// height and width). Fifteen segments of the largest size fit: 2 + 15 × 65 537 + 9 = 983 066 B. A sixteenth does not:
// 2 + 16 × 65 537 + 9 = 1 048 603 B, 27 B over. A file whose header is not within the head is not described by it, and is
// refused as any file over the read limit is.
pub const HEAD_BYTES: Bytes = Bytes::new(1024 * 1024);

// PIN(2026-12-11): 20, the bound Anthropic's documentation puts on a request ("keep the request to 20 or fewer image and
// document blocks", the vision design §b "한도"); a design value, not measured here. Images that would take the request past
// it push the oldest ones the model has seen out of it, down to [`IMAGES_KEPT`]; a call whose images would take those the
// model has not seen past it is answered by name (`too_many_images`) and its images are not kept; the chat's compaction
// policy arms at this many images on the path; and [`HELD_BYTES`] derives from it.
pub const IMAGES_PER_REQUEST: usize = 20;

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
// written, and what the request keeps beside them carry at most this. The images they push out of the request are held
// until the entry is appended, so the two together are less than 2 × this. Only one call's
// images are pending at a time (the calls of one answer are answered one at a time, and each call's `tool` entry, which
// puts its images on the path, is appended before the next call's images are judged), and a head does not move while a
// run is on, so every move has ended, made or refused, and left at most this held before a call's images are pending: they
// come on top of at most this. A compaction that keeps a turn whose images were let go reads them first, as a move does.
// So a session holds at most 2 × this = 157 286 400 B of file bytes [d]: the move's reading (1) is that much, and a call's
// images with the request they join (2) at most this plus this less what the request carries. The one case this does not
// cover is a move whose future is dropped between its reading and its line by a host that goes on with the session (the
// chat drops one only at quit, where the process ends): what it read stays held until the next append that adds an image
// or moves the head. The base64 a closed message holds
// for each of its images ([`crate::projection::Projection`]) is not counted here: it is the request's own bytes, 4/3 of
// the file's, so a request at the bound holds 78 643 200 B of blobs and up to 104 857 600 B of base64, 183 500 800 B
// together, 7/3 of the file bytes [d].
pub const HELD_BYTES: Bytes = Bytes::new(MAX_BYTES.get() * 20);

hex_type!(BlobHash, 32, "blob hash");

impl BlobHash {
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash = [0u8; 32];
        for (slot, byte) in hash.iter_mut().zip(digest(&SHA256, bytes).as_ref()) {
            *slot = *byte;
        }
        Self::from_bytes(hash)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ImageMedia {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
}

impl ImageMedia {
    #[must_use]
    pub const fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLimits {
    pub max_side: u32,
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
    #[must_use]
    pub const fn none() -> Self {
        Self {
            max_side: u32::MAX,
            max_bytes: Bytes::new(u64::MAX),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    NotAnImage,
    UnsupportedFormat {
        format: Format,
    },
    TooLarge {
        width: u32,
        height: u32,
        bytes: Bytes,
        max_side: u32,
        max_bytes: Bytes,
    },
    HeaderDamaged {
        media: ImageMedia,
        damage: Damage,
    },
    NotWhole {
        media: ImageMedia,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedImage {
    bytes: Arc<[u8]>,
    media: ImageMedia,
    width: u32,
    height: u32,
    sha256: BlobHash,
}

impl CheckedImage {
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

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn shared(&self) -> Arc<[u8]> {
        Arc::clone(&self.bytes)
    }

    #[must_use]
    pub const fn media(&self) -> ImageMedia {
        self.media
    }

    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub const fn sha256(&self) -> BlobHash {
        self.sha256
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageHead {
    media: ImageMedia,
    width: u32,
    height: u32,
    bytes: Bytes,
}

impl ImageHead {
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

    #[must_use]
    pub fn refusal(&self, limits: &ImageLimits) -> Option<ImageError> {
        too_large(self.width, self.height, self.bytes, limits)
    }

    #[must_use]
    pub const fn media(&self) -> ImageMedia {
        self.media
    }

    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub const fn bytes(&self) -> Bytes {
        self.bytes
    }
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImagesFull {
    #[error(
        "{carried} images you have not seen yet are waiting and one request carries at most {limit}, so the images this call returned were not kept"
    )]
    Count { carried: usize, limit: usize },
    #[error(
        "the request's images are {carried} and the ones this call returned are {adding} more, past the {limit} a request carries"
    )]
    Bytes {
        carried: Bytes,
        adding: Bytes,
        limit: Bytes,
    },
}

impl ImagesFull {
    #[must_use]
    pub const fn next_step(self) -> &'static str {
        if let Self::Count { .. } = self {
            return "go on with the images you get now, then read these in your next answer";
        }
        "ask the user to send one more message and then run /compact (it keeps the last turn whole, so it frees only the images of earlier turns), or to branch back before an earlier image; then read the image again"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRef {
    pub sha256: BlobHash,
    pub media: ImageMedia,
    pub bytes: Bytes,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolImage {
    pub label: String,
    pub sha256: BlobHash,
    pub media: ImageMedia,
    pub bytes: Bytes,
    pub width: u32,
    pub height: u32,
}

impl ToolImage {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabeledImage {
    pub label: String,
    pub image: CheckedImage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unavailability {
    Missing,
    Damaged,
    OverBound,
    NotLoaded,
}

impl Unavailability {
    #[must_use]
    pub const fn next_step(self) -> &'static str {
        match self {
            Self::Missing | Self::Damaged => {
                "branch from before the entry that names it, or restore its blob file"
            }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "image_unavailable: the image {sha256} is {why} — a path that holds it cannot be sent; {}",
    why.next_step()
)]
pub struct ImageUnavailable {
    pub sha256: BlobHash,
    pub why: Unavailability,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentImage {
    media: ImageMedia,
    bytes: Arc<[u8]>,
}

impl SentImage {
    #[must_use]
    pub const fn media(&self) -> ImageMedia {
        self.media
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn write_data_url(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"data:");
        out.extend_from_slice(self.media.mime().as_bytes());
        out.extend_from_slice(b";base64,");
        base64_into(&self.bytes, out);
    }

    pub(crate) fn data_url_len(&self) -> usize {
        b"data:;base64,"
            .len()
            .saturating_add(self.media.mime().len())
            .saturating_add(base64::encoded_len(self.bytes.len()))
    }
}

#[derive(Clone, Debug)]
enum Slot {
    Held(Arc<[u8]>, u64),
    Gone(Unavailability),
}

#[derive(Clone, Debug, Default)]
pub struct ImageSource {
    slots: BTreeMap<BlobHash, Slot>,
    next: u64,
}

impl ImageSource {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn stamp(&mut self) -> u64 {
        let stamp = self.next;
        self.next = self.next.saturating_add(1);
        stamp
    }

    pub fn hold(&mut self, image: &CheckedImage) {
        let stamp = self.stamp();
        self.slots
            .insert(image.sha256(), Slot::Held(Arc::clone(&image.bytes), stamp));
    }

    pub fn offer(&mut self, hash: BlobHash, bytes: Vec<u8>) {
        let slot = if BlobHash::of(&bytes) == hash {
            Slot::Held(Arc::from(bytes), self.stamp())
        } else {
            Slot::Gone(Unavailability::Damaged)
        };
        self.slots.insert(hash, slot);
    }

    #[must_use]
    pub fn lost(&self, hash: BlobHash) -> bool {
        matches!(self.slots.get(&hash), Some(Slot::Gone(_)))
    }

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

    pub fn lose(&mut self, hash: BlobHash, why: Unavailability) {
        self.slots.insert(hash, Slot::Gone(why));
    }

    #[must_use]
    pub fn holds(&self, hash: BlobHash) -> bool {
        matches!(self.slots.get(&hash), Some(Slot::Held(..)))
    }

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
