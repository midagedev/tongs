//! The work folder a session was started in, as its first header records it (design §3.1), and how it stands to the
//! folder a chat or a list works in.
//!
//! A journal either records the folder or does not: [`Folder::Unrecorded`] is what a journal written before headers
//! held one reads as, and what a session made with no folder granted writes (nothing). It is never an empty text and
//! never a folder guessed from where the journal lies. [`Folder::standing`] is the one place that decides whether two
//! folders are the same, for `--continue`, `--session`, both session lists and the resume card.

use serde::{Deserialize, Serialize};

use super::names::FolderPath;
use crate::workfolder::{Access, WorkFolder};

/// A folder granted beyond the one a session started in, with what it allows, as the header records it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Added {
    /// The folder, absolute with its links followed, as the work folder held it.
    pub path: FolderPath,
    /// What the file tools may do below it.
    pub access: Access,
}

/// The folder a session was started in: recorded, or not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Folder {
    /// The journal records none: it was written before a header held the folder, or its session was made with no
    /// folder granted.
    #[default]
    Unrecorded,
    /// The folder, as the work folder held it when the session was made: absolute, symlinks followed.
    At(FolderPath),
    /// The folder, and the folders granted beside it ([`Added`], at least one): a reopened session is granted the same.
    With {
        /// The folder the session started in.
        start: FolderPath,
        /// The folders beyond it, in the order granted.
        added: Vec<Added>,
    },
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
    /// command start, with the folders granted beside it; none when no folder is granted.
    #[must_use]
    pub fn started_in(work: &WorkFolder) -> Self {
        work.start()
            .cloned()
            .map_or(Self::Unrecorded, |start| Self::granted(start, work.added()))
    }

    /// `start` with the folders `added` beside it: [`Folder::At`] when there are none, so one folder has one spelling.
    #[must_use]
    pub fn granted(start: FolderPath, added: Vec<Added>) -> Self {
        if added.is_empty() {
            Self::At(start)
        } else {
            Self::With { start, added }
        }
    }

    /// The folders granted beside the one the session started in; none for a journal that records none.
    #[must_use]
    pub fn added(&self) -> &[Added] {
        match self {
            Self::With { added, .. } => added,
            Self::At(_) | Self::Unrecorded => &[],
        }
    }

    /// Whether the journal records no folder.
    #[must_use]
    pub const fn is_unrecorded(&self) -> bool {
        matches!(self, Self::Unrecorded)
    }

    /// The recorded folder, or none for a journal that records none.
    #[must_use]
    pub const fn recorded(&self) -> Option<&FolderPath> {
        match self {
            Self::At(path) | Self::With { start: path, .. } => Some(path),
            Self::Unrecorded => None,
        }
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
        match (self.recorded(), work.start()) {
            (None, _) => Standing::Unrecorded,
            (Some(recorded), Some(here)) if recorded == here => Standing::Here,
            (Some(recorded), Some(_) | None) => Standing::Elsewhere(recorded),
        }
    }
}

/// The header field's wire form, read by `#[serde(deserialize_with = "folder::wire::deserialize")]`: the folder is its
/// text, and a header that records none has no field. The folders granted beside it are a field of their own (`added`,
/// optional like every field the format grew), joined to the text by the header's reader ([`Folder::granted`]), so a
/// build that does not know them refuses the line as `unknown_field` and not as a `folder` of another shape. The writing
/// half is [`Folder::start`] and [`Folder::added`]: the header writes the fields by hand and leaves them out for an
/// unrecorded folder, and `Folder` has no `Serialize` of its own, so no value of it fails to write, no struct that holds
/// one can write what the reader refuses, and no other struct can hold one without saying how.
pub(super) mod wire {
    use serde::{Deserialize, Deserializer};

    use super::{Folder, FolderPath};

    /// A folder is its text; a field that is there and is not does not read (a journal that records no folder has no
    /// field, which the header's `default` reads as [`Folder::Unrecorded`]), and `null` is not an absent field.
    pub(in crate::entry) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Folder, D::Error> {
        FolderPath::deserialize(deserializer).map(Folder::At)
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::{Folder, FolderPath, wire};

    /// A struct with a folder field the way the header reads it.
    #[derive(Debug, PartialEq, Eq, Deserialize)]
    struct Holder {
        #[serde(default, deserialize_with = "wire::deserialize")]
        folder: Folder,
    }

    #[test]
    fn a_folder_field_reads_as_its_text_and_an_absent_one_as_none_recorded_and_a_null_not_at_all() {
        let at = Folder::At(FolderPath::new("/work/a").expect("an absolute path"));
        assert_eq!(
            serde_json::from_str::<Holder>(r#"{"folder":"/work/a"}"#)
                .expect("reads")
                .folder,
            at,
            "the text is the folder"
        );
        assert_eq!(
            serde_json::from_str::<Holder>("{}").expect("reads").folder,
            Folder::Unrecorded,
            "an absent field reads as none recorded"
        );
        assert!(
            serde_json::from_str::<Holder>(r#"{"folder":null}"#).is_err(),
            "a null is not an absent field: the journal that holds one does not read, and no header writes one"
        );
    }

    #[test]
    fn the_recorded_folder_is_what_a_folder_holds_and_none_for_the_unrecorded() {
        let path = FolderPath::new("/w").expect("an absolute path");
        assert_eq!(Folder::At(path.clone()).recorded(), Some(&path));
        assert_eq!(Folder::Unrecorded.recorded(), None, "nothing to record");
    }
}
