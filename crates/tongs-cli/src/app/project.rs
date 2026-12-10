//! The project's instruction file: `AGENTS.md` in the work folder's root, read once when a new session starts and made
//! part of that session's system text. Seven of the seven agent harnesses surveyed in `docs/features.md` read a file
//! of the repository first; this is tongs's.
//!
//! The rules of version 1, which `--help` states from the constants here:
//!
//! - one name, [`NAME`]: no other file name (no `CLAUDE.md`), no walk up through the parent folders, no file in the
//!   user's home folder;
//! - a file longer than [`LIMIT`] bytes is refused by name, never cut, and so is one that is not UTF-8 text;
//! - no file of that name is not an error: the session starts without it;
//! - `--no-project-file` does not look for it;
//! - the header of a session is fixed for the session's life, so the file is read once, when the session is made; a
//!   reopened session keeps the system text its journal holds. The type says so: [`Project`] is built only where a new
//!   session is, and the reopening code has no place to put one.
//!
//! The file is the system text as it is, with no wrapper of ours around it: what reaches the wire is what the project
//! wrote. Where a `tongs run` script has a `system` directive of its own too, [`Project::system_text`] puts the file's
//! text first and the script's second.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::args::ProjectFile;
use crate::exit::Exit;

/// The one file name the project file has.
pub(crate) const NAME: &str = "AGENTS.md";

/// The most bytes of the project file that are read; a longer file is refused.
// PIN(2026-12-10): design value [d]. The text rides in the header of every request of the session. 32 KiB is about
// 8k tokens at 4 bytes a token [u: the ratio varies with the tokenizer and the language]: a quarter of a 32k-token
// window and all of an 8k one. A file that long is a manual, not instructions.
pub(crate) const LIMIT: u64 = 32 * 1024;

/// What stands between the file's text and a script's own system text.
const SEPARATOR: &str = "\n\n";

/// The project's instruction file as a new session meets it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Project {
    /// `--no-project-file`: the file was not looked for.
    Skipped,
    /// The folder was looked in.
    Looked(Presence),
}

/// What a folder's root holds under [`NAME`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Presence {
    /// No file of that name; `path` is where it would be.
    Absent { path: PathBuf },
    /// The file, read.
    Found(Instructions),
}

impl Presence {
    /// Where the file is, or would be.
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Absent { path } => path,
            Self::Found(found) => &found.path,
        }
    }

    /// What `folder`'s root holds under [`NAME`]. Blocking file IO, done before the runtime starts (R19).
    ///
    /// # Errors
    ///
    /// [`Error`] for a file that is there and cannot be used: unreadable, not a file, over [`LIMIT`] or not UTF-8. A
    /// file that is not there is [`Presence::Absent`], not an error.
    pub(crate) fn look(folder: &Path) -> Result<Self, Error> {
        let path = folder.join(NAME);
        // Looked at before it is opened: opening a named pipe waits for a writer, and a name that is not a file is
        // refused, not waited for.
        match fs::metadata(&path) {
            Ok(found) if found.is_file() => {}
            Ok(_) => return Err(Error::NotAFile { path }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::Absent { path });
            }
            Err(error) => return Err(Error::Unreadable { path, error }),
        }
        let file = File::open(&path).map_err(|error| Error::Unreadable {
            path: path.clone(),
            error,
        })?;
        read(file, path).map(Self::Found)
    }
}

/// A project file that was read: UTF-8 text of at most [`LIMIT`] bytes. Only [`Presence::look`] makes one, so nothing
/// that holds one checks it again.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Instructions {
    path: PathBuf,
    text: String,
}

impl Project {
    /// What `folder`'s root holds under [`NAME`], unless `policy` says not to look.
    ///
    /// # Errors
    ///
    /// What [`Presence::look`] refuses.
    pub(crate) fn read(policy: ProjectFile, folder: &Path) -> Result<Self, Error> {
        match policy {
            ProjectFile::Skip => Ok(Self::Skipped),
            ProjectFile::Read => Presence::look(folder).map(Self::Looked),
        }
    }

    /// The system text of a new session: the file's text, then (after a blank line) `own`, the system text the
    /// session's script gives. The file comes first because it holds the project's standing rules and the script is
    /// the more particular, so what the script says last reads as the refinement. A file that is only blank space adds
    /// nothing, and neither does a missing or skipped one; with neither text there is no system message at all.
    pub(crate) fn system_text(&self, own: Option<&str>) -> Option<String> {
        let file = match self {
            Self::Looked(Presence::Found(found)) if !found.text.trim().is_empty() => {
                Some(found.text.as_str())
            }
            Self::Looked(Presence::Found(_) | Presence::Absent { .. }) | Self::Skipped => None,
        };
        match (file, own) {
            (Some(file), Some(own)) => Some(format!("{}{SEPARATOR}{own}", file.trim_end())),
            (Some(only), None) | (None, Some(only)) => Some(only.to_owned()),
            (None, None) => None,
        }
    }
}

/// The text of the opened file at `path`, checked: a file still (the name was a file when [`Presence::look`] looked, and
/// may have been replaced since), at most [`LIMIT`] bytes, UTF-8.
fn read(file: File, path: PathBuf) -> Result<Instructions, Error> {
    // The handle's own metadata, so a name that changes meaning between the check and the read is not trusted.
    let is_file = file
        .metadata()
        .map_err(|error| Error::Unreadable {
            path: path.clone(),
            error,
        })?
        .is_file();
    if !is_file {
        return Err(Error::NotAFile { path });
    }
    // One byte past the limit: enough to tell a file of exactly [`LIMIT`] bytes from a longer one, without reading a
    // file that is far longer than that.
    let mut bytes = Vec::new();
    file.take(LIMIT.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| Error::Unreadable {
            path: path.clone(),
            error,
        })?;
    if u64::try_from(bytes.len()).is_ok_and(|read| read > LIMIT) {
        return Err(Error::TooLarge { path });
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(Instructions { path, text }),
        Err(error) => Err(Error::NotUtf8 {
            path,
            valid_up_to: error.utf8_error().valid_up_to(),
        }),
    }
}

/// Why a project file that is there cannot be used.
#[derive(Debug)]
pub(crate) enum Error {
    /// The file cannot be opened or read.
    Unreadable { path: PathBuf, error: io::Error },
    /// The name is there but is not a file (a folder, a pipe).
    NotAFile { path: PathBuf },
    /// The file is longer than [`LIMIT`] bytes.
    TooLarge { path: PathBuf },
    /// The file is not UTF-8; `valid_up_to` is the offset of the first bad byte.
    NotUtf8 { path: PathBuf, valid_up_to: usize },
}

impl Error {
    /// The file the refusal is about.
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Unreadable { path, .. }
            | Self::NotAFile { path }
            | Self::TooLarge { path }
            | Self::NotUtf8 { path, .. } => path,
        }
    }

    /// The name a script can match on.
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Unreadable { .. } => "project_file_unreadable",
            Self::NotAFile { .. } => "project_file_not_a_file",
            Self::TooLarge { .. } => "project_file_too_large",
            Self::NotUtf8 { .. } => "project_file_not_utf8",
        }
    }

    /// The exit code: the project file is a settings file of the project, so a refusal of it is the code for a
    /// setting that does not fit.
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Unreadable { .. }
            | Self::NotAFile { .. }
            | Self::TooLarge { .. }
            | Self::NotUtf8 { .. } => Exit::Config,
        }
    }
}

impl fmt::Display for Error {
    /// `<name>: <what> — <next step>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.name())?;
        match self {
            Self::Unreadable { path, error } => write!(
                f,
                "{} cannot be read: {error} — check its permissions, or pass --no-project-file",
                path.display()
            ),
            Self::NotAFile { path } => write!(
                f,
                "{} is not a file — remove it or make it a file, or pass --no-project-file",
                path.display()
            ),
            Self::TooLarge { path } => write!(
                f,
                "{} is longer than {LIMIT} bytes, and tongs does not cut it — shorten it, or pass --no-project-file",
                path.display()
            ),
            Self::NotUtf8 { path, valid_up_to } => write!(
                f,
                "{} is not UTF-8 text (the first bad byte is at offset {valid_up_to}) — save it as UTF-8, or pass --no-project-file",
                path.display()
            ),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests;
