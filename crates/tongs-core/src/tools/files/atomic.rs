//! Atomic file replacement: a temporary file in the same directory, synced, given the old file's permissions, then
//! renamed over the target, and the directory that holds the target synced. A reader sees the old file or the new one,
//! never a half-written one, and a crash after the call returns leaves the new one: the rename is a change of the
//! directory, which is made durable by syncing the directory, as the journal's store does for its own renames
//! (`store::dir::durable`, the one owner of that sync). A directory the call had to make is synced too, in the
//! directory above it, so the whole path of a new file is durable, not only its last name.
//!
//! What a rename does not keep, and this module does not either:
//!
//! - **Hard links.** The target is replaced by a new file, so a second name for the old file keeps the old bytes and the
//!   target no longer shares them with it.
//! - **The owner and group.** The new file belongs to the user running tongs. The permission bits are copied from the
//!   file it replaces; the owner, the group, extended attributes and ACLs are not.
//! - **A link at the target.** A target that is a link is refused (the plan resolved it already), not replaced.
//!
//! A directory sync that fails after the rename is returned as [`ToolError::Io`] with the op [`SYNC_OP`]. The file has
//! been replaced when that error comes back: it says the new name may not survive a crash, not that nothing was written.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::store::dir::durable::{Durable, sync_dir};
use crate::tools::error::ToolError;
use crate::tools::support::{Stop, io_error};
use crate::workfolder::{WorkFolderError, WorkPath};

/// What a failed directory sync is called in [`ToolError::Io`]: the step after the rename, which the file has survived.
pub(super) const SYNC_OP: &str = "sync the directory holding";

/// Temporary names tried before giving up: a collision is another writer's temp file in flight.
// PIN(2026-12-09): design value; two writers to one directory at once is the only way to need a second name.
const TEMP_ATTEMPTS: u32 = 64;

/// What [`atomic_write`] did to the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Written {
    /// The file did not exist.
    Created,
    /// The file existed and now holds the new bytes, with its old permissions.
    Replaced,
}

/// Writes `bytes` as the whole content of `path`, creating missing directories above it, and returns once the new name
/// is durable.
///
/// # Errors
///
/// A named [`ToolError`] for a target that cannot be written (a directory, a link, a read-only root, a path the
/// file system refuses) and [`ToolError::Cancelled`]; [`ToolError::Io`] with the op [`SYNC_OP`] when the file was
/// replaced and the directory that holds it could not be synced.
///
/// Cancel safety of the blocking section: the stop flag is checked before the temporary file is made and again right
/// before the rename. At either check the target is untouched and no temporary file is left. The rename and the syncs
/// after it cannot be withdrawn: if the flag is set after the last check, the new file is whole and is synced.
pub(super) fn atomic_write(
    path: &WorkPath,
    bytes: &[u8],
    stop: &Stop,
) -> Result<Written, ToolError> {
    atomic_write_synced(path, bytes, stop, sync_dir)
}

/// [`atomic_write`] with the directory sync it makes handed in, so that a test sees which directories are synced and
/// what the file system held when each was. The sync returns [`Durable`], which only [`sync_dir`] makes: a write cannot
/// be handed a sync that does nothing (R41), as the store's blob put cannot.
fn atomic_write_synced(
    path: &WorkPath,
    bytes: &[u8],
    stop: &Stop,
    sync: impl Fn(&Path) -> io::Result<Durable>,
) -> Result<Written, ToolError> {
    // The plan refused a read-only root already; the one place that writes a file asks again.
    path.ensure_writable()?;
    let target = path.as_path();
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(ToolError::IsRoot {
            path: path.shown().to_owned(),
        });
    };
    let existing = match fs::symlink_metadata(target) {
        Ok(meta) => Some(meta),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(io_error("write", path, &error)),
    };
    if let Some(meta) = &existing {
        if meta.is_dir() {
            return Err(ToolError::NotAFile {
                path: path.shown().to_owned(),
            });
        }
        if meta.file_type().is_symlink() {
            // A link appeared where the plan found none: renaming over it would replace the link itself.
            return Err(ToolError::WorkFolder(WorkFolderError::Changed {
                requested: path.requested().to_owned(),
            }));
        }
    }
    stop.check()?;
    // Read before the directories are made: a directory that is not there yet is one whose own name must be synced.
    let made = missing_dirs(parent);
    fs::create_dir_all(parent).map_err(|error| io_error("write", path, &error))?;
    let (temp, mut file) = create_temp(parent, &name.to_string_lossy(), path)?;
    let finished = finish(&mut file, bytes, existing.as_ref(), stop)
        .and_then(|()| fs::rename(&temp, target).map_err(|error| io_error("write", path, &error)));
    drop(file);
    if let Err(error) = finished {
        discard(&temp);
        return Err(error);
    }
    // The rename is done: the new file is in place, so a failure from here on does not remove it.
    // Always `Io` with the sync's op, whatever the kind: a folder that vanished is not "the file was not found".
    sync_names(parent, &made, &sync).map_err(|error| ToolError::Io {
        op: SYNC_OP,
        path: path.shown().to_owned(),
        kind: error.kind(),
    })?;
    Ok(if existing.is_some() {
        Written::Replaced
    } else {
        Written::Created
    })
}

/// The directories at and above `parent` that are not there yet, `parent` first: what [`fs::create_dir_all`] will make.
fn missing_dirs(parent: &Path) -> Vec<&Path> {
    parent
        .ancestors()
        .take_while(|dir| {
            !dir.as_os_str().is_empty()
                && matches!(fs::symlink_metadata(dir), Err(error) if error.kind() == io::ErrorKind::NotFound)
        })
        .collect()
}

/// Makes the names a write made durable: the file's own, in `parent`, then each directory in `made` in the directory
/// that holds it. The first failure ends it.
fn sync_names(
    parent: &Path,
    made: &[&Path],
    sync: &impl Fn(&Path) -> io::Result<Durable>,
) -> io::Result<()> {
    sync(parent)?;
    for above in made.iter().filter_map(|dir| dir.parent()) {
        sync(above)?;
    }
    Ok(())
}

/// Writes, syncs and sets permissions on the temporary file, then checks the stop flag one last time.
fn finish(
    file: &mut File,
    bytes: &[u8],
    existing: Option<&fs::Metadata>,
    stop: &Stop,
) -> Result<(), ToolError> {
    let failed = |error: &io::Error| ToolError::Io {
        op: "write",
        path: "the temporary file".to_owned(),
        kind: error.kind(),
    };
    file.write_all(bytes).map_err(|error| failed(&error))?;
    file.sync_all().map_err(|error| failed(&error))?;
    if let Some(meta) = existing {
        file.set_permissions(meta.permissions())
            .map_err(|error| failed(&error))?;
    }
    stop.check()
}

/// Creates a new file next to the target, trying numbered names until one is free.
fn create_temp(parent: &Path, name: &str, path: &WorkPath) -> Result<(PathBuf, File), ToolError> {
    for attempt in 0..TEMP_ATTEMPTS {
        let temp = parent.join(format!(".{name}.tongs-{attempt}"));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error("write", path, &error)),
        }
    }
    Err(ToolError::Io {
        op: "write",
        path: path.shown().to_owned(),
        kind: io::ErrorKind::AlreadyExists,
    })
}

/// Removes a temporary file after a failure. The failure that led here is the one reported; a temp file this cannot
/// remove is named `.<name>.tongs-<n>` beside the target and is harmless.
fn discard(temp: &Path) {
    fs::remove_file(temp).ok();
}

#[cfg(test)]
mod tests;
