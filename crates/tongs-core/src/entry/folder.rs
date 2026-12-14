use serde::{Deserialize, Serialize};

use super::names::FolderPath;
use crate::workfolder::{Access, WorkFolder};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Added {
    pub path: FolderPath,
    pub access: Access,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Folder {
    #[default]
    Unrecorded,
    At(FolderPath),
    With {
        start: FolderPath,
        added: Vec<Added>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing<'a> {
    Here,
    Elsewhere(&'a FolderPath),
    Unrecorded,
}

impl Folder {
    #[must_use]
    pub fn started_in(work: &WorkFolder) -> Self {
        work.start()
            .cloned()
            .map_or(Self::Unrecorded, |start| Self::granted(start, work.added()))
    }

    #[must_use]
    pub fn granted(start: FolderPath, added: Vec<Added>) -> Self {
        if added.is_empty() {
            Self::At(start)
        } else {
            Self::With { start, added }
        }
    }

    #[must_use]
    pub fn added(&self) -> &[Added] {
        match self {
            Self::With { added, .. } => added,
            Self::At(_) | Self::Unrecorded => &[],
        }
    }

    #[must_use]
    pub const fn is_unrecorded(&self) -> bool {
        matches!(self, Self::Unrecorded)
    }

    #[must_use]
    pub const fn recorded(&self) -> Option<&FolderPath> {
        match self {
            Self::At(path) | Self::With { start: path, .. } => Some(path),
            Self::Unrecorded => None,
        }
    }

    #[must_use]
    pub fn standing(&self, work: &WorkFolder) -> Standing<'_> {
        match (self.recorded(), work.start()) {
            (None, _) => Standing::Unrecorded,
            (Some(recorded), Some(here)) if recorded == here => Standing::Here,
            (Some(recorded), Some(_) | None) => Standing::Elsewhere(recorded),
        }
    }
}

pub(super) mod wire {
    use serde::{Deserialize, Deserializer};

    use super::{Folder, FolderPath};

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
