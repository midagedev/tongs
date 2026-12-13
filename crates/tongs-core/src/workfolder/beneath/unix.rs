//! [`Dir`] on Unix: descriptors, `openat` and friends from rustix's safe `fs` module (no `unsafe`, R1).

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, Dir as Listing, FileType, Mode, OFlags, fchmod, mkdirat, openat, renameat,
    statat, unlinkat,
};
use rustix::io::Errno;

use super::{Entry, Kind, Opened, Special, check};
use crate::store::dir::durable::{Durable, sync_held};

/// How a directory is opened: read-only, and nothing followed, so a link in its place is a refusal.
const SEARCH: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A directory held open. Cloning it is a `dup`.
#[derive(Debug)]
pub(crate) struct Dir {
    file: File,
    /// Where it was opened, for a person's eyes and for a test: never opened again.
    path: PathBuf,
    /// Walks a name list one component at a time even where the kernel can resolve it in one call. Only a test sets it,
    /// to run the walk macOS and an old Linux take on a machine that has `openat2`.
    by_component: bool,
}

/// What [`Dir::make_dirs`] made.
#[derive(Debug)]
pub(crate) struct Made {
    /// The deepest directory of the list: the one that holds the file.
    pub(crate) dir: Dir,
    /// The directory each directory that was made was made in, deepest first: the directories whose own entries changed,
    /// besides `dir`, so each is synced after the rename.
    pub(crate) above: Vec<Dir>,
}

/// What `statat` says of a name: not followed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Meta {
    /// What it is.
    pub(crate) kind: Kind,
    /// Its size in bytes.
    pub(crate) len: u64,
    mode: Mode,
}

impl Meta {
    /// Gives `file` this entry's permission bits (the new file that replaces it keeps them).
    ///
    /// # Errors
    ///
    /// The `fchmod` failure.
    pub(crate) fn keep_permissions(&self, file: &File) -> io::Result<()> {
        fchmod(file, self.mode).map_err(io::Error::from)
    }
}

/// Whether `error` is the refusal of a link where a name was expected to be a plain directory or file: `ELOOP`, which the
/// walk makes of both `ELOOP` and the `ENOTDIR` Linux gives a link opened as a directory.
pub(crate) fn link_in_the_way(error: &io::Error) -> bool {
    error.raw_os_error() == Some(Errno::LOOP.raw_os_error())
}

/// The listing of a directory: names with what they are, `.` and `..` left out.
pub(crate) struct Entries {
    list: Listing,
    owner: File,
}

impl Iterator for Entries {
    type Item = io::Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let entry = match self.list.read()? {
                Ok(entry) => entry,
                Err(errno) => return Some(Err(errno.into())),
            };
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            let name = OsString::from_vec(name.to_vec());
            let kind = match entry.file_type() {
                FileType::Directory => Kind::Dir,
                FileType::RegularFile => Kind::File,
                FileType::Symlink => Kind::Link,
                // A file system that does not say in the listing: ask, a link not followed.
                FileType::Unknown => {
                    match statat(&self.owner, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(stat) => kind_of(FileType::from_raw_mode(stat.st_mode)),
                        Err(errno) => return Some(Err(errno.into())),
                    }
                }
                FileType::Fifo
                | FileType::Socket
                | FileType::CharacterDevice
                | FileType::BlockDevice => Kind::Special(special_of(entry.file_type())),
            };
            return Some(Ok(Entry { name, kind }));
        }
    }
}

fn kind_of(file_type: FileType) -> Kind {
    match file_type {
        FileType::Directory => Kind::Dir,
        FileType::RegularFile => Kind::File,
        FileType::Symlink => Kind::Link,
        FileType::Fifo
        | FileType::Socket
        | FileType::CharacterDevice
        | FileType::BlockDevice
        | FileType::Unknown => Kind::Special(special_of(file_type)),
    }
}

/// What a type that is not a file, a directory or a link is.
fn special_of(file_type: FileType) -> Special {
    match file_type {
        FileType::Fifo => Special::Pipe,
        FileType::Socket => Special::Socket,
        FileType::CharacterDevice | FileType::BlockDevice => Special::Device,
        FileType::Directory | FileType::RegularFile | FileType::Symlink | FileType::Unknown => {
            Special::Unknown
        }
    }
}

impl Dir {
    fn new(fd: OwnedFd, path: PathBuf, by_component: bool) -> Self {
        Self {
            file: File::from(fd),
            path,
            by_component,
        }
    }

    /// The directory at `path`, which is absolute with every link followed already (a granted root's canonical path),
    /// opened from `/` one component at a time with no link followed: a link that has appeared in the root's own path
    /// since it was granted is a refusal.
    ///
    /// # Errors
    ///
    /// The `open` that failed, [`link_in_the_way`] for a link, [`io::ErrorKind::InvalidInput`] for a relative path.
    pub(crate) fn root(path: &str) -> io::Result<Self> {
        let Some(rest) = path.strip_prefix('/') else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a root is an absolute path",
            ));
        };
        let top = openat(CWD, "/", SEARCH, Mode::empty())?;
        let names = rest
            .split('/')
            .filter(|name| !name.is_empty())
            .map(check)
            .collect::<io::Result<Vec<_>>>()?;
        Self::new(top, PathBuf::from("/"), false).dir(&names)
    }

    /// The same directory, held again.
    ///
    /// # Errors
    ///
    /// The `dup` failure.
    pub(crate) fn dup(&self) -> io::Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
            path: self.path.clone(),
            by_component: self.by_component,
        })
    }

    /// Where this directory was opened: for messages and tests, never to open.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The directory `names` leads to below this one, nothing followed. No names is this directory again.
    ///
    /// # Errors
    ///
    /// The `open` that failed; [`link_in_the_way`] when a name is a link.
    pub(crate) fn dir(&self, names: &[&str]) -> io::Result<Self> {
        let fd = self.walk(names, SEARCH, Mode::empty())?;
        let mut path = self.path.clone();
        path.extend(names);
        Ok(Self::new(fd, path, self.by_component))
    }

    /// The thing `names` leads to below this directory, open read-only, nothing followed, and what it is, read off the
    /// descriptor that came open: a regular file, a directory, or a pipe, socket or device that is closed again unread
    /// ([`Opened`]).
    ///
    /// It is opened `O_NONBLOCK`, so a named pipe that has no writer is not waited for, and `O_NOCTTY`, so a terminal
    /// device does not become this process's. A regular file and a directory ignore both. The walk's own kind
    /// ([`Kind::Special`]) keeps a tool from asking for such a name at all; this is for the name that was a file when
    /// the walk listed it and is a pipe now.
    ///
    /// # Errors
    ///
    /// The `open` that failed; [`link_in_the_way`] when a name is a link.
    pub(crate) fn open(&self, names: &[&str]) -> io::Result<Opened> {
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        match self.walk(names, flags, Mode::empty()) {
            Ok(fd) => Opened::of(File::from(fd)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(error),
            // A socket cannot be opened (`ENXIO` on Linux, `EOPNOTSUPP` on macOS) and a device may refuse the open: what
            // the name is, is the answer, not the errno. A name that is not one of those keeps the error it got.
            Err(error) => self.named_special(names).ok_or(error),
        }
    }

    /// What the name `names` leads to is, when it is a pipe, socket or device by `lstat`: the answer for an `open` that
    /// failed. `None` for any other name, and for one that is gone.
    fn named_special(&self, names: &[&str]) -> Option<Opened> {
        let (last, above) = names.split_last()?;
        let meta = self.dir(above).ok()?.stat(last).ok()?;
        match meta.kind {
            Kind::Special(special) => Some(Opened::Special(special)),
            Kind::Dir | Kind::File | Kind::Link => None,
        }
    }

    /// A new file called `name` in this directory, open for writing; it must not be there.
    ///
    /// # Errors
    ///
    /// The `open` that failed, [`io::ErrorKind::AlreadyExists`] for a name that is taken.
    pub(crate) fn create_new(&self, name: &str) -> io::Result<File> {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(
            &self.file,
            check(name)?,
            flags,
            Mode::from_bits_truncate(0o666),
        )?;
        Ok(File::from(fd))
    }

    /// The directory `names` leads to below this one, making each that is not there, a link in a name's place a refusal.
    ///
    /// # Errors
    ///
    /// The `open` or `mkdir` that failed; [`link_in_the_way`] when a name is a link.
    pub(crate) fn make_dirs(&self, names: &[&str]) -> io::Result<Made> {
        let mut dir = self.dup()?;
        let mut above = Vec::new();
        for &name in names {
            let next = match dir.dir(&[name]) {
                Ok(next) => next,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // Another writer making the same directory first is the same outcome.
                    match mkdirat(&dir.file, check(name)?, Mode::from_bits_truncate(0o777)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(errno) => return Err(errno.into()),
                    }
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
    /// The `stat` failure; [`io::ErrorKind::NotFound`] when there is no such name.
    pub(crate) fn stat(&self, name: &str) -> io::Result<Meta> {
        let stat = statat(&self.file, check(name)?, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(Meta {
            kind: kind_of(FileType::from_raw_mode(stat.st_mode)),
            len: u64::try_from(stat.st_size).unwrap_or(0),
            mode: Mode::from_raw_mode(stat.st_mode),
        })
    }

    /// The names in this directory.
    ///
    /// # Errors
    ///
    /// The failure to open it for listing.
    pub(crate) fn entries(&self) -> io::Result<Entries> {
        Ok(Entries {
            list: Listing::read_from(&self.file)?,
            owner: self.file.try_clone()?,
        })
    }

    /// Renames `from` in this directory to `to` in `into`: both directories held, so neither name is looked up from a
    /// path. Replaces `to` when it is a file, as `rename(2)` does.
    ///
    /// # Errors
    ///
    /// The `rename` failure; [`io::ErrorKind::CrossesDevices`] across file systems.
    pub(crate) fn rename(&self, from: &str, into: &Self, to: &str) -> io::Result<()> {
        renameat(&self.file, check(from)?, &into.file, check(to)?).map_err(io::Error::from)
    }

    /// Removes the file `name` from this directory.
    ///
    /// # Errors
    ///
    /// The `unlink` failure.
    pub(crate) fn remove_file(&self, name: &str) -> io::Result<()> {
        unlinkat(&self.file, check(name)?, AtFlags::empty()).map_err(io::Error::from)
    }

    /// Makes this directory's names durable.
    ///
    /// # Errors
    ///
    /// The `fsync` failure.
    pub(crate) fn sync(&self) -> io::Result<Durable> {
        sync_held(&self.file)
    }

    /// Opens `names` below this directory with `flags`, nothing followed.
    fn walk(&self, names: &[&str], flags: OFlags, mode: Mode) -> io::Result<OwnedFd> {
        let names = names
            .iter()
            .map(|name| check(name))
            .collect::<io::Result<Vec<_>>>()?;
        #[cfg(target_os = "linux")]
        if !self.by_component && !names.is_empty() {
            match fast(self.file.as_fd(), &names, flags, mode) {
                // `ENOSYS`: no `openat2`. `ENOTDIR`: also what Linux says for a link opened as a directory, which the
                // walk by component tells from a file and answers as `ELOOP`.
                Err(Errno::NOSYS | Errno::NOTDIR) => {}
                done => return done.map_err(io::Error::from),
            }
        }
        by_component(self.file.as_fd(), &names, flags, mode).map_err(io::Error::from)
    }
}

/// One `openat2`: every name resolved beneath the directory with no link followed, magic links included. The kernel
/// refuses a link with `ELOOP` and an escape with `EXDEV`; `ENOSYS` is a kernel from before 5.6, which [`by_component`]
/// answers.
#[cfg(target_os = "linux")]
fn fast(
    start: BorrowedFd<'_>,
    names: &[&str],
    flags: OFlags,
    mode: Mode,
) -> Result<OwnedFd, Errno> {
    use rustix::fs::{ResolveFlags, openat2};
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    openat2(
        start,
        names.join("/"),
        flags | OFlags::CLOEXEC,
        mode,
        resolve,
    )
}

/// The walk by name, one `openat` with `O_NOFOLLOW` a component, which every Unix has. A name that is a link is `ELOOP`
/// whichever errno the system gave for it (Linux says `ENOTDIR` for a link opened as a directory).
fn by_component(
    start: BorrowedFd<'_>,
    names: &[&str],
    flags: OFlags,
    mode: Mode,
) -> Result<OwnedFd, Errno> {
    let step = |parent: BorrowedFd<'_>, name: &str, flags: OFlags, mode: Mode| {
        openat(
            parent,
            name,
            flags | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode,
        )
        .map_err(|errno| {
            let is_link = matches!(errno, Errno::LOOP | Errno::NOTDIR)
                && matches!(
                    statat(parent, name, AtFlags::SYMLINK_NOFOLLOW),
                    Ok(found) if FileType::from_raw_mode(found.st_mode) == FileType::Symlink
                );
            if is_link { Errno::LOOP } else { errno }
        })
    };
    let Some((last, above)) = names.split_last() else {
        return step(start, ".", flags, mode);
    };
    let mut held: Option<OwnedFd> = None;
    for name in above {
        let parent = held.as_ref().map_or(start, AsFd::as_fd);
        held = Some(step(parent, name, SEARCH, Mode::empty())?);
    }
    step(held.as_ref().map_or(start, AsFd::as_fd), last, flags, mode)
}

/// The test seam: the same directory whose walks go one component at a time, which is how a test runs macOS's walk on Linux.
#[cfg(test)]
mod seam {
    use super::Dir;

    impl Dir {
        pub(crate) fn by_component(mut self) -> Self {
            self.by_component = true;
            self
        }
    }
}
