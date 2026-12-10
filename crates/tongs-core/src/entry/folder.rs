//! The work folder a session was started in, as its first header records it (design §3.1), and how it stands to the
//! folder a chat or a list works in.
//!
//! A journal either records the folder or does not: [`Folder::Unrecorded`] is what a journal written before headers
//! held one reads as, and what a session made with no folder granted writes (nothing). It is never an empty text and
//! never a folder guessed from where the journal lies. [`Folder::standing`] is the one place that decides whether two
//! folders are the same, for `--continue`, `--session`, both session lists and the resume card.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::names::FolderPath;
use crate::workfolder::WorkFolder;

/// The folder a session was started in: recorded, or not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Folder {
    /// The journal records none: it was written before a header held the folder, or its session was made with no
    /// folder granted.
    #[default]
    Unrecorded,
    /// The folder, as the work folder held it when the session was made: absolute, symlinks followed.
    At(FolderPath),
}

/// How a session's recorded folder stands to the folder the chat or the list works in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing<'a> {
    /// The session was started in this folder.
    Here,
    /// The session was started in another folder, recorded as given; that folder may no longer exist.
    Elsewhere(&'a FolderPath),
    /// The journal records no folder.
    Unrecorded,
}

impl Folder {
    /// The folder a session made with `work` is started in: the first granted root, where a relative path and a
    /// command start; none when no folder is granted.
    #[must_use]
    pub fn started_in(work: &WorkFolder) -> Self {
        work.start().map_or(Self::Unrecorded, Self::At)
    }

    /// Whether the journal records no folder.
    #[must_use]
    pub const fn is_unrecorded(&self) -> bool {
        matches!(self, Self::Unrecorded)
    }

    /// How this folder stands to the first root of `work`.
    ///
    /// Folders are the same when their texts are: the recorded one was written from a work folder, whose roots are
    /// absolute with symlinks followed and no trailing separator, so a link and its target, and a path typed with a
    /// trailing slash, are one text on both sides. A folder that no longer exists is compared as recorded and is
    /// simply another one: nothing here reads the disk. Case is not folded: whether the volume folds it is unknown
    /// here, and a session taken for another folder is opened on purpose, never lost.
    #[must_use]
    pub fn standing(&self, work: &WorkFolder) -> Standing<'_> {
        match (self, work.start()) {
            (Self::Unrecorded, _) => Standing::Unrecorded,
            (Self::At(recorded), Some(here)) if *recorded == here => Standing::Here,
            (Self::At(recorded), Some(_) | None) => Standing::Elsewhere(recorded),
        }
    }
}

impl Serialize for Folder {
    /// The recorded folder as its text. An unrecorded one has no value: the header leaves the field out, so asking for
    /// its value is the named failure `unencodable`, never an empty text.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::At(path) => path.serialize(serializer),
            Self::Unrecorded => Err(serde::ser::Error::custom(
                "an unrecorded folder has no value to write: the header leaves the field out",
            )),
        }
    }
}

impl<'de> Deserialize<'de> for Folder {
    /// A folder is its text; a field that is there and is not an absolute path does not read (a journal that records
    /// no folder has no field, which the header's `default` reads as [`Folder::Unrecorded`]).
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        FolderPath::deserialize(deserializer).map(Self::At)
    }
}
