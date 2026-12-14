use std::path::{Path, PathBuf};

use tongs_core::workfolder::Access;

const READ_ONLY: &str = ":ro";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AddDir {
    pub(crate) path: String,
    pub(crate) access: Access,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Empty;

impl AddDir {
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

    pub(crate) fn text(&self) -> String {
        match self.access {
            Access::ReadWrite => self.path.clone(),
            Access::ReadOnly => format!("{}{READ_ONLY}", self.path),
        }
    }

    pub(crate) fn place(&self, work: &Path) -> PathBuf {
        work.join(&self.path)
    }
}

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
