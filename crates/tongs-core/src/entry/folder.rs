//! The work folder a session was started in, as its first header records it (design §3.1), and how it stands to the
//! folder a chat or a list works in.
//!
//! A journal either records the folder or does not: [`Folder::Unrecorded`] is what a journal written before headers
//! held one reads as, and what a session made with no folder granted writes (nothing). It is never an empty text and
//! never a folder guessed from where the journal lies. [`Folder::standing`] is the one place that decides whether two
//! folders are the same, for `--continue`, `--session`, both session lists and the resume card.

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
        work.start().cloned().map_or(Self::Unrecorded, Self::At)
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
            Self::At(path) => Some(path),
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
        match (self, work.start()) {
            (Self::Unrecorded, _) => Standing::Unrecorded,
            (Self::At(recorded), Some(here)) if recorded == here => Standing::Here,
            (Self::At(recorded), Some(_) | None) => Standing::Elsewhere(recorded),
        }
    }
}

/// The header field's wire form, read by `#[serde(deserialize_with = "folder::wire::deserialize")]`: the folder is its
/// text, and a header that records none has no field. There is no writing half: the header writes the field by hand and
/// leaves it out for an unrecorded folder, and `Folder` has no `Serialize` of its own, so no value of it fails to write,
/// no struct that holds one can write what the reader refuses, and no other struct can hold one without saying how.
pub(super) mod wire {
    use serde::{Deserialize, Deserializer};

    use super::{Folder, FolderPath};

    /// A folder is its text; a field that is there and is not an absolute path does not read (a journal that records
    /// no folder has no field, which the header's `default` reads as [`Folder::Unrecorded`]), and `null` is not an
    /// absent field.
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
