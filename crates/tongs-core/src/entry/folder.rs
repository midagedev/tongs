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

/// The header field's wire form, for `#[serde(with = "folder::wire")]`: the folder is its text, and a header that
/// records none has no field. The rule lives on the field, not on [`Folder`]: `Folder` has no `Serialize` of its own,
/// so no value of it fails to write and no other struct that holds one can fail at run time.
pub(super) mod wire {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Folder, FolderPath};

    /// The recorded folder as its text. The header skips the field for an unrecorded folder
    /// (`skip_serializing_if = "Folder::is_unrecorded"`), so the `None` this writes for one is never written into a
    /// journal, and a journal that held it would not read ([`deserialize`] takes a text only).
    pub(in crate::entry) fn serialize<S: Serializer>(
        folder: &Folder,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        folder.recorded().serialize(serializer)
    }

    /// A folder is its text; a field that is there and is not an absolute path does not read (a journal that records
    /// no folder has no field, which the header's `default` reads as [`Folder::Unrecorded`]).
    pub(in crate::entry) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Folder, D::Error> {
        FolderPath::deserialize(deserializer).map(Folder::At)
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::{Folder, FolderPath, wire};

    /// A struct with a folder field the way the header holds it.
    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct Holder {
        #[serde(default, skip_serializing_if = "Folder::is_unrecorded", with = "wire")]
        folder: Folder,
    }

    #[test]
    fn a_folder_field_is_its_text_and_an_unrecorded_one_is_no_field_and_neither_fails_to_write() {
        let at = Folder::At(FolderPath::new("/work/a").expect("an absolute path"));
        let written = serde_json::to_string(&Holder { folder: at.clone() })
            .expect("a recorded folder writes");
        assert_eq!(
            written, r#"{"folder":"/work/a"}"#,
            "the text, as the journal holds it"
        );
        let none = serde_json::to_string(&Holder {
            folder: Folder::Unrecorded,
        })
        .expect("an unrecorded folder writes: it is the absent field, not a failure");
        assert_eq!(none, "{}", "an unrecorded folder leaves the field out");
        assert_eq!(
            serde_json::from_str::<Holder>(&written)
                .expect("reads back")
                .folder,
            at,
            "what is written reads back"
        );
        assert_eq!(
            serde_json::from_str::<Holder>(&none)
                .expect("reads back")
                .folder,
            Folder::Unrecorded,
            "an absent field reads as none recorded"
        );
        assert!(
            serde_json::from_str::<Holder>(r#"{"folder":null}"#).is_err(),
            "a null is not an absent field: the journal that holds one does not read"
        );
    }

    #[test]
    fn the_recorded_folder_is_what_a_folder_holds_and_none_for_the_unrecorded() {
        let path = FolderPath::new("/w").expect("an absolute path");
        assert_eq!(Folder::At(path.clone()).recorded(), Some(&path));
        assert_eq!(Folder::Unrecorded.recorded(), None, "nothing to record");
    }
}
