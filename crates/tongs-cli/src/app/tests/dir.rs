//! A temporary folder for the unit tests that need files, removed when it goes out of scope. Each one is named for its
//! test, the process and a counter, so tests that run side by side never share one.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A folder under the system's temporary one, named by where it leads.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    /// A new, empty folder for the test `name`, with its links resolved.
    ///
    /// 2026-12-12, tongs153: the chat places a path where it leads (the work folder, the kept places), and the system's
    /// temp folder leads elsewhere on macOS (`/var/folders/…` is `/private/var/folders/…`, the name a sandbox profile
    /// matches). A test that compares what the chat placed with the folder it made must be given the folder's own path.
    pub(crate) fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tongs-cli-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
        let own =
            fs::canonicalize(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
        Self(own)
    }

    /// The folder.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Writes `bytes` to the file `name` of the folder and returns its path.
    pub(crate) fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // A leftover folder in the temp directory is harmless.
        fs::remove_dir_all(&self.0).ok();
    }
}
