//! [`Dir`] where there are no descriptors to hold (not Unix): the same methods over paths, check then use, as the file
//! tools always were. No Windows build ships (SECURITY.md), so nothing here closes the race; it keeps the library
//! building there and the tools working.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use super::{Entry, Kind, Opened, Special, check};
use crate::store::dir::durable::{Durable, sync_dir};

/// A directory, by its path.
#[derive(Debug)]
pub(crate) struct Dir {
    path: PathBuf,
}

/// What [`Dir::make_dirs`] made.
#[derive(Debug)]
pub(crate) struct Made {
    /// The deepest directory of the list: the one that holds the file.
    pub(crate) dir: Dir,
    /// The directory each directory that was made was made in, deepest first.
    pub(crate) above: Vec<Dir>,
}

/// What `lstat` says of a name.
#[derive(Clone, Debug)]
pub(crate) struct Meta {
    /// What it is.
    pub(crate) kind: Kind,
    /// Its size in bytes.
    pub(crate) len: u64,
    permissions: fs::Permissions,
}

impl Meta {
    /// Gives `file` this entry's permissions.
    ///
    /// # Errors
    ///
    /// The failure to set them.
    pub(crate) fn keep_permissions(&self, file: &File) -> io::Result<()> {
        file.set_permissions(self.permissions.clone())
    }
}

/// No link is refused here, so none is ever named.
pub(crate) fn link_in_the_way(_error: &io::Error) -> bool {
    false
}

/// The listing of a directory.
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
    /// The directory at `path`.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] for a relative path; the `stat` failure; [`io::ErrorKind::NotADirectory`].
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

    /// The same directory.
    ///
    /// # Errors
    ///
    /// None here; the signature is the one the descriptor-holding form has.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the Unix descriptor-holding Dir::dup can fail; one signature for both"
    )]
    pub(crate) fn dup(&self) -> io::Result<Self> {
        Ok(Self {
            path: self.path.clone(),
        })
    }

    /// Where this directory is.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The directory `names` leads to below this one.
    ///
    /// # Errors
    ///
    /// The `stat` failure; [`io::ErrorKind::NotADirectory`].
    pub(crate) fn dir(&self, names: &[&str]) -> io::Result<Self> {
        Self {
            path: self.joined(names)?,
        }
        .checked()
    }

    /// The thing `names` leads to, open read-only, and what it is ([`Opened`]).
    ///
    /// # Errors
    ///
    /// The `open` failure.
    pub(crate) fn open(&self, names: &[&str]) -> io::Result<Opened> {
        Opened::of(File::open(self.joined(names)?)?)
    }

    /// A new file called `name`, open for writing; it must not be there.
    ///
    /// # Errors
    ///
    /// The `open` failure, [`io::ErrorKind::AlreadyExists`] for a name that is taken.
    pub(crate) fn create_new(&self, name: &str) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.joined(&[name])?)
    }

    /// The directory `names` leads to, making each that is not there.
    ///
    /// # Errors
    ///
    /// The `mkdir` or `stat` failure.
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

    /// What `name` is in this directory, a link not followed.
    ///
    /// # Errors
    ///
    /// The `lstat` failure.
    pub(crate) fn stat(&self, name: &str) -> io::Result<Meta> {
        let meta = fs::symlink_metadata(self.joined(&[name])?)?;
        Ok(Meta {
            kind: kind_of(&meta),
            len: meta.len(),
            permissions: meta.permissions(),
        })
    }

    /// The names in this directory.
    ///
    /// # Errors
    ///
    /// The failure to read it.
    pub(crate) fn entries(&self) -> io::Result<Entries> {
        fs::read_dir(&self.path).map(Entries)
    }

    /// Renames `from` in this directory to `to` in `into`.
    ///
    /// # Errors
    ///
    /// The `rename` failure.
    pub(crate) fn rename(&self, from: &str, into: &Self, to: &str) -> io::Result<()> {
        fs::rename(self.joined(&[from])?, into.joined(&[to])?)
    }

    /// Removes the file `name`.
    ///
    /// # Errors
    ///
    /// The `remove` failure.
    pub(crate) fn remove_file(&self, name: &str) -> io::Result<()> {
        fs::remove_file(self.joined(&[name])?)
    }

    /// Makes this directory's names durable.
    ///
    /// # Errors
    ///
    /// The sync failure.
    pub(crate) fn sync(&self) -> io::Result<Durable> {
        sync_dir(&self.path)
    }
}
