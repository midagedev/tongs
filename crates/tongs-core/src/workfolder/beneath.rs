//! `Dir`: a directory held open by descriptor, and the one place the file tools touch the disk by a path a model chose.
//!
//! The resolver ([`super::WorkFolder::resolve`]) places a path by reading the disk's names, and a name read once is not
//! a place: between that read and the use, another process can swap a directory and a symbolic link, and a string
//! opened afterwards leads outside the folder. So nothing opens a string. A [`Dir`] is a directory the process holds;
//! every name below it is opened relative to it with no link followed, so a name that became a link, or a directory that
//! was swapped for one, is a refusal (`ELOOP`, [`link_in_the_way`]) and never a place outside. The granted root is
//! opened the same way from `/` by its canonical path, and the tools walk the resolver's link-free names below it.
//!
//! What the resolver gives is only a list of names; what makes the use safe is that it is opened below a held
//! directory without following anything. A list that went stale lands on the place it names, inside the root.
//!
//! - **Unix** (`unix.rs`): `openat` with `O_NOFOLLOW` one component at a time, and on Linux one `openat2` with
//!   `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS` for several, falling back to the component walk where the kernel has no `openat2`
//!   (`ENOSYS`). Creation, the temporary file's rename, the directory syncs and `move` all go through the same held
//!   descriptors. A name opened for reading is opened `O_NONBLOCK`, which a regular file ignores and a pipe with no writer
//!   answers at once instead of waiting, and what came open is read off its descriptor ([`Opened`]) before anything is read
//!   from it.
//! - **Elsewhere** (`portable.rs`): the same methods over paths: check, then use, as before. No Windows build ships
//!   (SECURITY.md); this arm only keeps the library building there.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io;

#[cfg(not(unix))]
mod portable;
#[cfg(unix)]
mod unix;

#[cfg(not(unix))]
pub(crate) use portable::{Dir, Made, Meta, link_in_the_way};
#[cfg(unix)]
pub(crate) use unix::{Dir, Made, Meta, link_in_the_way};

/// What a name below a directory is, a link not followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A directory.
    Dir,
    /// A regular file.
    File,
    /// A symbolic link.
    Link,
    /// Anything else: a pipe, a socket or a device. It is never opened for its content (see [`Special`]).
    Special(Special),
}

/// What a name is that is neither a regular file, a directory nor a link. Opening one for reading can wait forever (a named
/// pipe with no writer) or have an effect of its own (a device), so no tool opens one to read it: the walk reports it as
/// its own kind, and `Dir::open` checks what it opened before it hands a file over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    /// A named pipe (FIFO).
    Pipe,
    /// A socket.
    Socket,
    /// A character or block device.
    Device,
    /// A file type the system gave no name here.
    Unknown,
}

impl Special {
    /// What `file_type`, which is not a regular file, a directory or a link, is.
    pub(crate) fn of(file_type: fs::FileType) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt as _;
            if file_type.is_fifo() {
                Self::Pipe
            } else if file_type.is_socket() {
                Self::Socket
            } else if file_type.is_char_device() || file_type.is_block_device() {
                Self::Device
            } else {
                Self::Unknown
            }
        }
        #[cfg(not(unix))]
        {
            let _ = file_type;
            Self::Unknown
        }
    }
}

impl fmt::Display for Special {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Pipe => "named pipe",
            Self::Socket => "socket",
            Self::Device => "device",
            Self::Unknown => "special file",
        })
    }
}

/// What `Dir::open` opened, as the opened descriptor says (`fstat`), never as the name said when it was listed: a regular
/// file replaced by a pipe between the walk and the open is [`Opened::Special`] and was not read.
#[derive(Debug)]
pub enum Opened {
    /// A regular file, open for reading, with the length `fstat` gave it.
    File {
        /// The open file.
        file: File,
        /// Its size in bytes.
        len: u64,
    },
    /// A directory. Its descriptor is not kept: a caller that wants to read one opens it with `Dir::dir`.
    Dir,
    /// A pipe, socket or device, closed again unread.
    Special(Special),
}

impl Opened {
    /// What the open `file` is, from its own `fstat`.
    pub(crate) fn of(file: File) -> io::Result<Self> {
        let meta = file.metadata()?;
        let file_type = meta.file_type();
        Ok(if file_type.is_file() {
            Self::File {
                file,
                len: meta.len(),
            }
        } else if file_type.is_dir() {
            Self::Dir
        } else {
            Self::Special(Special::of(file_type))
        })
    }
}

/// One name in a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    /// The name, as the system holds it.
    pub(crate) name: OsString,
    /// What it is, a link not followed.
    pub(crate) kind: Kind,
}

/// A name a [`Dir`] method may be given: one component, never empty, `.`, `..`, or holding a separator (`\` too on Windows) or NUL. The
/// resolver never produces another; a caller that did would be asking to leave the directory.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] for any other text.
pub(super) fn check(name: &str) -> io::Result<&str> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\0'])
        || (cfg!(windows) && name.contains('\\'));
    if bad {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a name below a directory is one plain component",
        ))
    } else {
        Ok(name)
    }
}

#[cfg(test)]
mod tests;
