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
//!   descriptors.
//! - **Elsewhere** (`portable.rs`): the same methods over paths: check, then use, as before. No Windows build ships
//!   (SECURITY.md); this arm only keeps the library building there.

use std::ffi::OsString;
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
    /// Anything else: a device, a pipe, a socket.
    Other,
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
