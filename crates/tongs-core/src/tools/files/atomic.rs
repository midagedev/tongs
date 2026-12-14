use std::fs::File;
use std::io::{self, Write};

use crate::store::dir::durable::Durable;
use crate::tools::error::ToolError;
use crate::tools::support::{Stop, io_error, special_file};
use crate::workfolder::beneath::{Dir, Kind, Made, Meta};
use crate::workfolder::{WorkFolderError, WorkPath};

pub(super) const SYNC_OP: &str = "sync the directory holding";

// PIN(2026-12-09): design value; two writers to one directory at once is the only way to need a second name.
const TEMP_ATTEMPTS: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Written {
    Created,
    Replaced,
}

pub(super) fn atomic_write(
    path: &WorkPath,
    bytes: &[u8],
    stop: &Stop,
) -> Result<Written, ToolError> {
    atomic_write_synced(path, bytes, stop, Dir::sync)
}

fn atomic_write_synced(
    path: &WorkPath,
    bytes: &[u8],
    stop: &Stop,
    sync: impl Fn(&Dir) -> io::Result<Durable>,
) -> Result<Written, ToolError> {
    path.ensure_writable()?;
    let Some((above, name)) = path.split() else {
        return Err(ToolError::IsRoot {
            path: path.shown().to_owned(),
        });
    };
    let failed = |error: &io::Error| io_error("write", path, error);
    let root = path.root_dir().map_err(|error| failed(&error))?;
    let existing = match root.dir(&above) {
        Ok(parent) => match parent.stat(name) {
            Ok(meta) => Some(meta),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(failed(&error)),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(failed(&error)),
    };
    match existing.as_ref().map(|meta| meta.kind) {
        Some(Kind::Dir) => {
            return Err(ToolError::NotAFile {
                path: path.shown().to_owned(),
            });
        }
        Some(Kind::Link) => {
            return Err(ToolError::WorkFolder(WorkFolderError::Changed {
                requested: path.requested().to_owned(),
            }));
        }
        Some(Kind::Special(what)) => return Err(special_file(path, what)),
        Some(Kind::File) | None => {}
    }
    stop.check()?;
    let made = root.make_dirs(&above).map_err(|error| failed(&error))?;
    let (temp, mut file) = create_temp(&made.dir, name, path)?;
    let finished = finish(&mut file, bytes, existing.as_ref(), stop).and_then(|()| {
        made.dir
            .rename(&temp, &made.dir, name)
            .map_err(|error| failed(&error))
    });
    drop(file);
    if let Err(error) = finished {
        discard(&made.dir, &temp);
        return Err(error);
    }
    sync_names(&made, &sync).map_err(|error| ToolError::Io {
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

fn sync_names(made: &Made, sync: &impl Fn(&Dir) -> io::Result<Durable>) -> io::Result<()> {
    sync(&made.dir)?;
    for above in &made.above {
        sync(above)?;
    }
    Ok(())
}

fn finish(
    file: &mut File,
    bytes: &[u8],
    existing: Option<&Meta>,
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
        meta.keep_permissions(file)
            .map_err(|error| failed(&error))?;
    }
    stop.check()
}

fn create_temp(parent: &Dir, name: &str, path: &WorkPath) -> Result<(String, File), ToolError> {
    for attempt in 0..TEMP_ATTEMPTS {
        let temp = format!(".{name}.tongs-{attempt}");
        match parent.create_new(&temp) {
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

fn discard(parent: &Dir, temp: &str) {
    parent.remove_file(temp).ok();
}

#[cfg(test)]
mod tests;
