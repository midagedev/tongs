//! The folders `--add-dir` and the config file's `add_dirs` grant beside the work folder, each `PATH` or `PATH:ro`.
//!
//! The file tools get them as roots of the work folder ([`tongs_core::workfolder::WorkFolder::granting`]): a `:ro` one is
//! read, listed and searched, and a write, an edit or a move into or out of it is refused by name; any other is a root
//! like the work folder. The shell's sandbox is handed the writable ones and no others, from the same work folder, so the
//! file tools and a confined command agree. `--sandbox off` leaves the shell unconfined and so does not hold a `:ro`
//! folder against a command; it does not widen the file tools either.

use std::path::{Path, PathBuf};

use tongs_core::workfolder::Access;

/// The suffix that grants a folder for reading only.
const READ_ONLY: &str = ":ro";

/// One folder granted beside the work folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AddDir {
    /// The folder as written: a relative path is taken from the work folder.
    pub(crate) path: String,
    /// What the file tools may do below it.
    pub(crate) access: Access,
}

/// A folder that names nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Empty;

impl AddDir {
    /// `PATH` or `PATH:ro`.
    ///
    /// # Errors
    ///
    /// [`Empty`] for text with no path in it.
    pub(crate) fn parse(text: &str) -> Result<Self, Empty> {
        let (path, access) = match text.strip_suffix(READ_ONLY) {
            Some(path) => (path, Access::ReadOnly),
            None => (text, Access::ReadWrite),
        };
        if path.is_empty() || path.contains('\0') {
            Err(Empty)
        } else {
            Ok(Self {
                path: path.to_owned(),
                access,
            })
        }
    }

    /// The text it was written as.
    pub(crate) fn text(&self) -> String {
        match self.access {
            Access::ReadWrite => self.path.clone(),
            Access::ReadOnly => format!("{}{READ_ONLY}", self.path),
        }
    }

    /// The place on disk: a relative path starts at `work`, the folder the tools start in.
    pub(crate) fn place(&self, work: &Path) -> PathBuf {
        work.join(&self.path)
    }
}

/// The folders of the file, then of the flags, none twice.
pub(crate) fn merged(file: &[AddDir], flags: &[AddDir]) -> Vec<AddDir> {
    let mut all: Vec<AddDir> = Vec::with_capacity(file.len() + flags.len());
    for dir in file.iter().chain(flags) {
        if !all.contains(dir) {
            all.push(dir.clone());
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_read_write_and_a_path_with_the_ro_suffix_is_read_only_and_nothing_is_nothing() {
        assert_eq!(
            AddDir::parse("/data/in").map(|dir| (dir.path, dir.access)),
            Ok(("/data/in".to_owned(), Access::ReadWrite))
        );
        let ro = AddDir::parse("../ref:ro").unwrap_or_else(|_| panic!("a path"));
        assert_eq!((ro.path.as_str(), ro.access), ("../ref", Access::ReadOnly));
        assert_eq!(ro.text(), "../ref:ro", "it reads back as it was written");
        assert_eq!(AddDir::parse(""), Err(Empty));
        assert_eq!(AddDir::parse(":ro"), Err(Empty), "a suffix is not a folder");
    }

    #[test]
    fn a_relative_folder_starts_at_the_work_folder_and_an_absolute_one_is_itself() {
        let dir = AddDir::parse("../ref").unwrap_or_else(|_| panic!("a path"));
        assert_eq!(dir.place(Path::new("/w/a")), Path::new("/w/a/../ref"));
        let dir = AddDir::parse("/abs").unwrap_or_else(|_| panic!("a path"));
        assert_eq!(dir.place(Path::new("/w/a")), Path::new("/abs"));
    }

    #[test]
    fn the_files_folders_come_first_then_the_flags_and_none_twice() {
        let of = |text: &str| AddDir::parse(text).unwrap_or_else(|_| panic!("a path"));
        let got = merged(&[of("/a"), of("/b:ro")], &[of("/c"), of("/a")]);
        assert_eq!(
            got.iter().map(AddDir::text).collect::<Vec<_>>(),
            ["/a", "/b:ro", "/c"]
        );
    }
}
