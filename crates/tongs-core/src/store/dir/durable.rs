//! The proof that a directory's names were made durable.
//!
//! A sync leaves no trace a test could read from the file system, so a sync that does nothing cannot be told from one
//! that works by looking at the files. What can be held is the wiring: the directory syncs of a blob put take their sync
//! as a function that returns [`Durable`], and only [`sync_dir`] in this file can make one (its field is private to the
//! module). A sync that does nothing cannot be written outside this file (R41), so a put cannot be handed one, and a
//! `sync_dir` that stops syncing is the one thing a test has to catch (`dir/tests.rs`).

use std::fs::File;
use std::io;
use std::path::Path;

/// That a directory's names were made durable: returned by [`sync_dir`] and by nothing else.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Durable(());

/// Syncs a directory, so a rename or a new file in it survives a crash. Windows has no directory handle to sync; there a
/// rename is durable once `MoveFileEx` returns, and the proof is given without a sync.
pub(crate) fn sync_dir(path: &Path) -> io::Result<Durable> {
    if cfg!(unix) {
        File::open(path)?.sync_all()?;
    }
    Ok(Durable(()))
}

/// Syncs a directory that is held open, so a rename or a new file in it survives a crash: the same proof as
/// [`sync_dir`], for a caller that holds the directory by descriptor and so never names it again (the work folder's
/// file tools, `workfolder::Dir`). Unix only: a directory is not a file there to Windows.
#[cfg(unix)]
pub(crate) fn sync_held(dir: &File) -> io::Result<Durable> {
    dir.sync_all()?;
    Ok(Durable(()))
}
