use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io;

#[cfg(not(unix))]
mod portable;
#[cfg(unix)]
mod unix;

#[cfg(not(unix))]
pub(crate) use portable::{Dir, FileStamp, Made, Meta, link_in_the_way};
#[cfg(unix)]
pub(crate) use unix::{Dir, FileStamp, Made, Meta, link_in_the_way};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Dir,
    File,
    Link,
    Special(Special),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    Pipe,
    Socket,
    Device,
    Unknown,
}

impl Special {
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

#[derive(Debug)]
pub enum Opened {
    File { file: File, len: u64 },
    Dir,
    Special(Special),
}

impl Opened {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) name: OsString,
    pub(crate) kind: Kind,
}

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
