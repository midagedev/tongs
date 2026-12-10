//! The folder a command is run in, read once: the one owner of "the current folder, or none, and why". A command that
//! only records it or marks it by it (`tongs sessions`, a script run, `tongs run --no-project-file`) asks for
//! [`Current::work`] and goes on without it; a command that cannot (`tongs run -p`, which reads the project file from
//! it, and `tongs chat` without `--work`, which works in it) asks for [`Current::required`] and is refused by name.
//! Nothing else in the binary reads the process's current directory: a seam that is not asked cannot be wrong.

use std::io;
use std::path::{Path, PathBuf};

use tongs_core::workfolder::{WorkFolder, WorkFolderError};

use super::Here;
use crate::failure::{Asker, Failure};

/// The current directory as a work folder, or why there is none.
#[derive(Debug)]
pub(crate) enum Current {
    /// The directory was read and granted.
    Folder {
        /// Where it is, as the process gave it.
        path: PathBuf,
        /// Granted as the work folder: what a new session records as the folder it was started in.
        work: WorkFolder,
    },
    /// There is none.
    None(Unavailable),
}

/// Why the current directory is no work folder.
#[derive(Debug)]
pub(crate) enum Unavailable {
    /// The process's current directory could not be read (it was removed, or it may not be read).
    Unread(io::Error),
    /// It was read and cannot be a work folder: not valid UTF-8, or not a directory that can be read.
    Ungranted(WorkFolderError),
}

impl Current {
    /// Reads the current directory through `here` and grants it. Asks `here` once.
    pub(crate) fn read(here: Here<'_>) -> Self {
        match here() {
            Err(error) => Self::None(Unavailable::Unread(error)),
            Ok(path) => match WorkFolder::new([&path]) {
                Ok(work) => Self::Folder { path, work },
                Err(error) => Self::None(Unavailable::Ungranted(error)),
            },
        }
    }

    /// The work folder, for a command that only records it or marks by it; none when there is none, and then the
    /// command goes on without it: a session it makes records no folder (the journal says so, never a guess) and a list
    /// marks no session as this folder's.
    pub(crate) const fn work(&self) -> Option<&WorkFolder> {
        match self {
            Self::Folder { work, .. } => Some(work),
            Self::None(_) => None,
        }
    }

    /// The directory and its work folder, for the command `asker` that cannot go on without them.
    ///
    /// # Errors
    ///
    /// [`Failure::CurrentDir`] when the directory cannot be read, with what `asker` can do instead;
    /// [`Failure::Work`] when it cannot be granted.
    pub(crate) fn required(&self, asker: Asker) -> Result<(&Path, &WorkFolder), Failure> {
        match self {
            Self::Folder { path, work } => Ok((path, work)),
            Self::None(Unavailable::Unread(error)) => Err(Failure::CurrentDir {
                error: io::Error::new(error.kind(), error.to_string()),
                asker,
            }),
            Self::None(Unavailable::Ungranted(error)) => Err(Failure::Work {
                error: error.clone(),
                asker,
            }),
        }
    }
}

#[cfg(test)]
mod tests;
