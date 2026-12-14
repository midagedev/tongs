#![cfg(test)]

use std::path::{Path, PathBuf};

use tongs_core::entry::Entry;
use tongs_core::ids::{Ids, RandomIds};

pub(crate) fn lines(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        entry.write_line(&mut out).unwrap();
    }
    out
}

pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        let name = RandomIds::new().unwrap().session();
        let path = std::env::temp_dir().join(format!("tongs-core-test-{name}"));
        if path.exists() {
            std::fs::remove_dir_all(&path).unwrap();
        }
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if std::fs::remove_dir_all(&self.0).is_err() {}
    }
}
