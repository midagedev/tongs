use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use super::{Entry, Kind, Opened, Special, check};
use crate::store::dir::durable::{Durable, sync_dir};

#[derive(Debug)]
pub(crate) struct Dir {
    path: PathBuf,
}

#[derive(Debug)]
pub(crate) struct Made {
    pub(crate) dir: Dir,
    pub(crate) above: Vec<Dir>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub(crate) len: u64,
    pub(crate) modified: Option<std::time::SystemTime>,
}

impl FileStamp {
    pub(crate) fn max_time_ns(self) -> Option<(i128, bool)> {
        let dur = self.modified?.duration_since(std::time::UNIX_EPOCH).ok()?;
        let ns = i128::try_from(dur.as_nanos()).ok()?;
        Some((ns, dur.subsec_nanos() != 0))
    }
}
#[derive(Clone, Debug)]
pub(crate) struct Meta {
    pub(crate) kind: Kind,
    pub(crate) len: u64,
    pub(crate) stamp: FileStamp,
    permissions: fs::Permissions,
}

impl Meta {
    pub(crate) fn keep_permissions(&self, file: &File) -> io::Result<()> {
        file.set_permissions(self.permissions.clone())
    }
}

pub(crate) fn link_in_the_way(_error: &io::Error) -> bool {
    false
}

pub(crate) struct Entries(fs::ReadDir);

impl Iterator for Entries {
    type Item = io::Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.0.next()?.and_then(|entry| {
            let file_type = entry.file_type()?;
            let kind = if file_type.is_symlink() {
                Kind::Link
            } else if file_type.is_dir() {
                Kind::Dir
            } else if file_type.is_file() {
                Kind::File
            } else {
                Kind::Special(Special::of(file_type))
            };
            Ok(Entry {
                name: entry.file_name(),
                kind,
            })
        }))
    }
}

fn kind_of(meta: &fs::Metadata) -> Kind {
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        Kind::Link
    } else if file_type.is_dir() {
        Kind::Dir
    } else if file_type.is_file() {
        Kind::File
    } else {
        Kind::Special(Special::of(file_type))
    }
}

impl Dir {
    pub(crate) fn root(path: &str) -> io::Result<Self> {
        let at = PathBuf::from(path);
        if !at.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a root is an absolute path",
            ));
        }
        Self { path: at }.checked()
    }

    fn checked(self) -> io::Result<Self> {
        if fs::symlink_metadata(&self.path)?.is_dir() {
            Ok(self)
        } else {
            Err(io::ErrorKind::NotADirectory.into())
        }
    }

    fn joined(&self, names: &[&str]) -> io::Result<PathBuf> {
        let mut path = self.path.clone();
        for name in names {
            path.push(check(name)?);
        }
        Ok(path)
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the Unix descriptor-holding Dir::dup can fail; one signature for both"
    )]
    pub(crate) fn dup(&self) -> io::Result<Self> {
        Ok(Self {
            path: self.path.clone(),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn dir(&self, names: &[&str]) -> io::Result<Self> {
        Self {
            path: self.joined(names)?,
        }
        .checked()
    }

    pub(crate) fn open(&self, names: &[&str]) -> io::Result<Opened> {
        Opened::of(File::open(self.joined(names)?)?)
    }

    pub(crate) fn create_new(&self, name: &str) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.joined(&[name])?)
    }

    pub(crate) fn make_dirs(&self, names: &[&str]) -> io::Result<Made> {
        let mut dir = self.dup()?;
        let mut above = Vec::new();
        for &name in names {
            let next = match dir.dir(&[name]) {
                Ok(next) => next,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(dir.joined(&[name])?)?;
                    let made = dir.dir(&[name])?;
                    above.push(dir);
                    made
                }
                Err(error) => return Err(error),
            };
            dir = next;
        }
        above.reverse();
        Ok(Made { dir, above })
    }

    pub(crate) fn stat(&self, name: &str) -> io::Result<Meta> {
        let meta = fs::symlink_metadata(self.joined(&[name])?)?;
        let len = meta.len();
        Ok(Meta {
            kind: kind_of(&meta),
            len,
            stamp: FileStamp {
                len,
                modified: meta.modified().ok(),
            },
            permissions: meta.permissions(),
        })
    }

    pub(crate) fn entries(&self) -> io::Result<Entries> {
        fs::read_dir(&self.path).map(Entries)
    }

    pub(crate) fn rename(&self, from: &str, into: &Self, to: &str) -> io::Result<()> {
        fs::rename(self.joined(&[from])?, into.joined(&[to])?)
    }

    pub(crate) fn remove_file(&self, name: &str) -> io::Result<()> {
        fs::remove_file(self.joined(&[name])?)
    }

    pub(crate) fn remove_dir(&self, name: &str) -> io::Result<()> {
        fs::remove_dir(self.joined(&[name])?)
    }

    pub(crate) fn read_link(&self, name: &str) -> io::Result<OsString> {
        fs::read_link(self.joined(&[name])?).map(PathBuf::into_os_string)
    }

    pub(crate) fn symlink(&self, _target: &OsStr, _name: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlinks are not supported on this platform",
        ))
    }
    pub(crate) fn sync(&self) -> io::Result<Durable> {
        sync_dir(&self.path)
    }
}
