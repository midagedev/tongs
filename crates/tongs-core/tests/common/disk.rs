#![cfg(test)]
//! What the tests that write a journal's bytes share: the lines of a list of entries and a temporary directory for
//! `DirStore`.

use std::path::{Path, PathBuf};

use tongs_core::entry::Entry;
use tongs_core::ids::{Ids, RandomIds};

/// The journal lines of `entries`.
pub(crate) fn lines(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        entry.write_line(&mut out).unwrap();
    }
    out
}

/// A directory under the system's temporary directory, removed when dropped.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        // A random name, so parallel tests and runs never meet (R18: no counter in a static).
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
        // A leftover directory under the temporary root is harmless; the test's verdict does not depend on it.
        if std::fs::remove_dir_all(&self.0).is_err() {}
    }
}
