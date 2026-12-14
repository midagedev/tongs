use std::io;
use std::path::{Path, PathBuf};

use tongs_core::workfolder::{WorkFolder, WorkFolderError};

use super::Here;
use crate::failure::{Asker, Failure};

#[derive(Debug)]
pub(crate) enum Current {
    Folder { path: PathBuf, work: WorkFolder },
    None(Unavailable),
}

#[derive(Debug)]
pub(crate) enum Unavailable {
    Unread(io::Error),
    Ungranted(WorkFolderError),
}

impl Current {
    pub(crate) fn read(here: Here<'_>) -> Self {
        match here() {
            Err(error) => Self::None(Unavailable::Unread(error)),
            Ok(path) => match WorkFolder::new([&path]) {
                Ok(work) => Self::Folder { path, work },
                Err(error) => Self::None(Unavailable::Ungranted(error)),
            },
        }
    }

    pub(crate) const fn work(&self) -> Option<&WorkFolder> {
        match self {
            Self::Folder { work, .. } => Some(work),
            Self::None(_) => None,
        }
    }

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
