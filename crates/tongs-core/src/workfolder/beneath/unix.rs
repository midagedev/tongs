use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, Dir as Listing, FileType, Mode, OFlags, fchmod, mkdirat, openat, readlinkat,
    renameat, statat, symlinkat, unlinkat,
};
use rustix::io::Errno;

use super::{Entry, Kind, Opened, Special, check};
use crate::store::dir::durable::{Durable, sync_held};

const SEARCH: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Debug)]
pub(crate) struct Dir {
    file: File,
    path: PathBuf,
    by_component: bool,
}

#[derive(Debug)]
pub(crate) struct Made {
    pub(crate) dir: Dir,
    pub(crate) above: Vec<Dir>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub(crate) len: u64,
    pub(crate) mtime_sec: i64,
    pub(crate) mtime_nsec: i64,
    pub(crate) ctime_sec: i64,
    pub(crate) ctime_nsec: i64,
    pub(crate) ino: u64,
    pub(crate) mode: Mode,
}

impl FileStamp {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "portable FileStamp::max_time_ns returns Option when modified time is unavailable"
    )]
    pub(crate) fn max_time_ns(self) -> Option<(i128, bool)> {
        let mtime = i128::from(self.mtime_sec) * 1_000_000_000 + i128::from(self.mtime_nsec);
        let ctime = i128::from(self.ctime_sec) * 1_000_000_000 + i128::from(self.ctime_nsec);
        let subsec = self.mtime_nsec != 0 || self.ctime_nsec != 0;
        Some((mtime.max(ctime), subsec))
    }
}

fn to_i64<T: TryInto<i64>>(value: T) -> i64 {
    value.try_into().unwrap_or(0)
}

fn to_u64<T: TryInto<u64>>(value: T) -> u64 {
    value.try_into().unwrap_or(0)
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Meta {
    pub(crate) kind: Kind,
    pub(crate) len: u64,
    pub(crate) stamp: FileStamp,
    mode: Mode,
}

impl Meta {
    pub(crate) fn keep_permissions(&self, file: &File) -> io::Result<()> {
        fchmod(file, self.mode).map_err(io::Error::from)
    }
}

pub(crate) fn link_in_the_way(error: &io::Error) -> bool {
    error.raw_os_error() == Some(Errno::LOOP.raw_os_error())
}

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

    pub(crate) fn dup(&self) -> io::Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
            path: self.path.clone(),
            by_component: self.by_component,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn dir(&self, names: &[&str]) -> io::Result<Self> {
        let fd = self.walk(names, SEARCH, Mode::empty())?;
        let mut path = self.path.clone();
        path.extend(names);
        Ok(Self::new(fd, path, self.by_component))
    }

    pub(crate) fn open(&self, names: &[&str]) -> io::Result<Opened> {
        let never_waits_for_a_writer_or_adopts_a_terminal =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        match self.walk(
            names,
            never_waits_for_a_writer_or_adopts_a_terminal,
            Mode::empty(),
        ) {
            Ok(fd) => Opened::of(File::from(fd)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(error),
            Err(error) => self.named_special(names).ok_or(error),
        }
    }

    fn named_special(&self, names: &[&str]) -> Option<Opened> {
        let (last, above) = names.split_last()?;
        let meta = self.dir(above).ok()?.stat(last).ok()?;
        match meta.kind {
            Kind::Special(special) => Some(Opened::Special(special)),
            Kind::Dir | Kind::File | Kind::Link => None,
        }
    }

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

    pub(crate) fn make_dirs(&self, names: &[&str]) -> io::Result<Made> {
        let mut dir = self.dup()?;
        let mut above = Vec::new();
        for &name in names {
            let next = match dir.dir(&[name]) {
                Ok(next) => next,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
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

    pub(crate) fn stat(&self, name: &str) -> io::Result<Meta> {
        let stat = statat(&self.file, check(name)?, AtFlags::SYMLINK_NOFOLLOW)?;
        let len = to_u64(stat.st_size);
        let mode = Mode::from_raw_mode(stat.st_mode);
        Ok(Meta {
            kind: kind_of(FileType::from_raw_mode(stat.st_mode)),
            len,
            stamp: FileStamp {
                len,
                mtime_sec: to_i64(stat.st_mtime),
                mtime_nsec: to_i64(stat.st_mtime_nsec),
                ctime_sec: to_i64(stat.st_ctime),
                ctime_nsec: to_i64(stat.st_ctime_nsec),
                ino: to_u64(stat.st_ino),
                mode,
            },
            mode,
        })
    }

    pub(crate) fn entries(&self) -> io::Result<Entries> {
        Ok(Entries {
            list: Listing::read_from(&self.file)?,
            owner: self.file.try_clone()?,
        })
    }

    pub(crate) fn rename(&self, from: &str, into: &Self, to: &str) -> io::Result<()> {
        renameat(&self.file, check(from)?, &into.file, check(to)?).map_err(io::Error::from)
    }

    pub(crate) fn remove_file(&self, name: &str) -> io::Result<()> {
        unlinkat(&self.file, check(name)?, AtFlags::empty()).map_err(io::Error::from)
    }

    pub(crate) fn remove_dir(&self, name: &str) -> io::Result<()> {
        unlinkat(&self.file, check(name)?, AtFlags::REMOVEDIR).map_err(io::Error::from)
    }

    pub(crate) fn read_link(&self, name: &str) -> io::Result<OsString> {
        let target = readlinkat(&self.file, check(name)?, Vec::new()).map_err(io::Error::from)?;
        Ok(OsString::from_vec(target.into_bytes()))
    }

    pub(crate) fn symlink(&self, target: &OsStr, name: &str) -> io::Result<()> {
        symlinkat(target, &self.file, check(name)?).map_err(io::Error::from)
    }
    pub(crate) fn sync(&self) -> io::Result<Durable> {
        sync_held(&self.file)
    }

    fn walk(&self, names: &[&str], flags: OFlags, mode: Mode) -> io::Result<OwnedFd> {
        let names = names
            .iter()
            .map(|name| check(name))
            .collect::<io::Result<Vec<_>>>()?;
        #[cfg(target_os = "linux")]
        if !self.by_component && !names.is_empty() {
            match fast(self.file.as_fd(), &names, flags, mode) {
                // WHY: ENOSYS is a kernel before 5.6, which has no `openat2`; ENOTDIR is what Linux says for a link opened as
                // a directory, which the walk by component tells from a file and answers as ELOOP.
                Err(Errno::NOSYS | Errno::NOTDIR) => {}
                done => return done.map_err(io::Error::from),
            }
        }
        by_component(self.file.as_fd(), &names, flags, mode).map_err(io::Error::from)
    }
}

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
