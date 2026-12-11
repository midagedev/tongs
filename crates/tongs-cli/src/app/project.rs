//! The project's instruction file: `AGENTS.md` in the work folder's root, read once when a new session starts and made
//! part of that session's system text. Seven of the seven agent harnesses surveyed in `docs/features.md` read a file
//! of the repository first; this is tongs's.
//!
//! The rules of version 1, which `--help` states from the constants here:
//!
//! - one name, [`NAME`]: no other file name (no `CLAUDE.md`), no walk up through the parent folders, no file in the
//!   user's home folder;
//! - the name may be a link: it is read through, and a link whose target is missing is refused by name, not read as no
//!   file;
//! - a file longer than [`LIMIT`] bytes is refused by name, never cut, and so is one that is not UTF-8 text;
//! - no file of that name is not an error: the session starts without it;
//! - `--no-project-file` does not look for it;
//! - the header of a session is fixed for the session's life, so the file is read once, when the session is made; a
//!   reopened session keeps the system text its journal holds. The type says so: [`Project`] is built only where a new
//!   session is, and the reopening code has no place to put one;
//! - a script run never reads it (`tongs run --script` measures, so its request bytes do not depend on the folder it is
//!   run from): `tongs run -p` and `tongs chat` do. The choice is carried by `RunSource` in `crate::args`, so no run
//!   holds both a script file's `system` line and a project file's text.
//!
//! The file's text goes into the system text as it is, after the chosen text and the heading `crate::system` puts
//! between them (with the setting `system = none`, the file is the system text alone, as it is): what reaches the wire is
//! what the project wrote.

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
    /// [`Error`] for a name that is there and cannot be used: unreadable, not a file, a link to nothing, over [`LIMIT`] or
    /// not UTF-8. A name that is not there is [`Presence::Absent`], not an error.
    pub(crate) fn look(folder: &Path) -> Result<Self, Error> {
        let path = folder.join(NAME);
        // The name itself first, a link not followed: only a name that is not there is `Absent`.
        let named = match fs::symlink_metadata(&path) {
            Ok(named) => named,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::Absent { path });
            }
            Err(error) => return Err(Error::Unreadable { path, error }),
        };
        // Then what it leads to, looked at before it is opened: opening a named pipe waits for a writer, and a name
        // that is not a file is refused, not waited for.
        match fs::metadata(&path) {
            Ok(found) if found.is_file() => {}
            Ok(_) => return Err(Error::NotAFile { path }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return if named.file_type().is_symlink() {
                    Err(dangling(path))
                } else {
                    // Not a link, and gone since it was looked at: it is not there.
                    Ok(Self::Absent { path })
                };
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

    /// The file's path, when one was found.
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::Looked(Presence::Found(found)) => Some(&found.path),
            Self::Looked(Presence::Absent { .. }) | Self::Skipped => None,
        }
    }

    /// The file's part of a new session's system text ([`crate::system`] joins it after the chosen text): the file's text
    /// as it is. A file that is only blank space adds nothing, and neither does a missing or skipped one.
    pub(crate) fn system_text(&self) -> Option<String> {
        match self {
            Self::Looked(Presence::Found(found)) if !found.text.trim().is_empty() => {
                Some(found.text.clone())
            }
            Self::Looked(Presence::Found(_) | Presence::Absent { .. }) | Self::Skipped => None,
        }
    }
}

/// The refusal of the link at `path`, whose target is missing: with the target it names, when that can be read.
fn dangling(path: PathBuf) -> Error {
    match fs::read_link(&path) {
        Ok(target) => Error::DanglingLink { path, target },
        Err(error) => Error::Unreadable { path, error },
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
///
/// It has no `Display`: the way out its refusal names depends on who is asking ([`Asker`]), so every caller that shows
/// it says which through [`Error::says`], and a new caller that does not will not compile.
#[derive(Debug)]
pub(crate) enum Error {
    /// The file cannot be opened or read.
    Unreadable { path: PathBuf, error: io::Error },
    /// The name is there but is not a file (a folder, a pipe, a link to one).
    NotAFile { path: PathBuf },
    /// The name is a link, and what it names is not there.
    DanglingLink { path: PathBuf, target: PathBuf },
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
            | Self::DanglingLink { path, .. }
            | Self::TooLarge { path }
            | Self::NotUtf8 { path, .. } => path,
        }
    }

    /// The name a script can match on.
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Unreadable { .. } => "project_file_unreadable",
            Self::NotAFile { .. } => "project_file_not_a_file",
            Self::DanglingLink { .. } => "project_file_dangling_link",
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
            | Self::DanglingLink { .. }
            | Self::TooLarge { .. }
            | Self::NotUtf8 { .. } => Exit::Config,
        }
    }
}

/// Who is told that the project file cannot be used, which decides the way out the refusal names: the same way
/// `failure::Asker` decides it for a work folder that cannot be granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asker {
    /// A command line (`tongs chat`, `tongs run -p`): it can be run again with `--no-project-file`.
    CommandLine,
    /// A chat that is open (`/new` reads the file again): its session stays open, and a flag cannot be passed from
    /// inside it, so the flag is for the next start.
    OpenChat,
}

impl Error {
    /// The refusal as `asker` reads it: `<name>: <what> — <next step>`. The step is the file's own fix and then the
    /// way out `asker` has.
    pub(crate) fn says(&self, asker: Asker) -> String {
        let (what, fix) = match self {
            Self::Unreadable { path, error } => (
                format!("{} cannot be read: {error}", path.display()),
                "check its permissions".to_owned(),
            ),
            Self::NotAFile { path } => (
                format!("{} is not a file", path.display()),
                "remove it or make it a file".to_owned(),
            ),
            Self::DanglingLink { path, target } => (
                format!(
                    "{} is a link to {}, which is not there",
                    path.display(),
                    target.display()
                ),
                "point the link at a file, or remove it".to_owned(),
            ),
            Self::TooLarge { path } => (
                format!(
                    "{} is longer than {LIMIT} bytes, and tongs does not cut it",
                    path.display()
                ),
                "shorten it".to_owned(),
            ),
            Self::NotUtf8 { path, valid_up_to } => (
                format!(
                    "{} is not UTF-8 text (the first bad byte is at offset {valid_up_to})",
                    path.display()
                ),
                "save it as UTF-8".to_owned(),
            ),
        };
        let next = match asker {
            Asker::CommandLine => format!("{fix}, or pass --no-project-file"),
            Asker::OpenChat => {
                format!("this session stays open; {fix}, or quit and start with --no-project-file")
            }
        };
        format!("{}: {what} — {next}", self.name())
    }
}

#[cfg(test)]
mod tests;
