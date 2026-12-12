//! Atomic file replacement: a temporary file in the same directory, synced, given the old file's permissions, then
//! renamed over the target. A reader sees the old file or the new one, never a half-written one.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::tools::error::ToolError;
use crate::tools::support::{Stop, io_error};
use crate::workfolder::{WorkFolderError, WorkPath};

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

/// Writes `bytes` as the whole content of `path`, creating missing directories above it.
///
/// Cancel safety of the blocking section: the stop flag is checked before the temporary file is made and again right
/// before the rename. At either check the target is untouched and no temporary file is left. The rename itself cannot be
/// withdrawn: if the flag is set after the last check, the new file is whole.
pub(super) fn atomic_write(
    path: &WorkPath,
    bytes: &[u8],
    stop: &Stop,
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
    fs::create_dir_all(parent).map_err(|error| io_error("write", path, &error))?;
    let (temp, mut file) = create_temp(parent, &name.to_string_lossy(), path)?;
    let finished = finish(&mut file, bytes, existing.as_ref(), stop)
        .and_then(|()| fs::rename(&temp, target).map_err(|error| io_error("write", path, &error)));
    drop(file);
    if let Err(error) = finished {
        discard(&temp);
        return Err(error);
    }
    Ok(if existing.is_some() {
        Written::Replaced
    } else {
        Written::Created
    })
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
