use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::args::ProjectFile;
use crate::exit::Exit;

pub(crate) const NAME: &str = "AGENTS.md";

pub(crate) const FALLBACK: &str = "CLAUDE.md";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Name {
    Agents,
    Claude,
}

impl Name {
    pub(crate) const fn file(self) -> &'static str {
        match self {
            Self::Agents => NAME,
            Self::Claude => FALLBACK,
        }
    }
}

// PIN(2026-12-10): design value [d]. The text rides in the header of every request of the session. 32 KiB is about
// 8k tokens at 4 bytes a token [u: the ratio varies with the tokenizer and the language]: a quarter of a 32k-token
// window and all of an 8k one. A file that long is a manual, not instructions.
pub(crate) const LIMIT: u64 = 32 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Project {
    Skipped,
    Looked(Presence),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Presence {
    Absent { path: PathBuf },
    Found(Instructions),
}

enum Named {
    Absent(PathBuf),
    Read(Instructions),
}

impl Presence {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Absent { path } => path,
            Self::Found(found) => &found.path,
        }
    }

    pub(crate) const fn unread(&self) -> Option<Name> {
        match self {
            Self::Found(found) => found.unread,
            Self::Absent { .. } => None,
        }
    }

    pub(crate) fn look(folder: &Path) -> Result<Self, Error> {
        match look_named(folder, Name::Agents)? {
            Named::Read(mut found) => {
                found.unread = left_unread(folder, &found.path);
                Ok(Self::Found(found))
            }
            Named::Absent(path) => match look_named(folder, Name::Claude)? {
                Named::Read(found) => Ok(Self::Found(found)),
                Named::Absent(_) => Ok(Self::Absent { path }),
            },
        }
    }
}

fn look_named(folder: &Path, name: Name) -> Result<Named, Error> {
    let path = folder.join(name.file());
    let named = match fs::symlink_metadata(&path) {
        Ok(named) => named,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Named::Absent(path));
        }
        Err(error) => return Err(Error::Unreadable { path, error }),
    };
    match fs::metadata(&path) {
        Ok(found) if found.is_file() => {}
        Ok(_) => return Err(Error::NotAFile { path }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return if named.file_type().is_symlink() {
                Err(dangling(path))
            } else {
                Ok(Named::Absent(path))
            };
        }
        Err(error) => return Err(Error::Unreadable { path, error }),
    }
    let file = File::open(&path).map_err(|error| Error::Unreadable {
        path: path.clone(),
        error,
    })?;
    read(file, path, name).map(Named::Read)
}

fn left_unread(folder: &Path, read: &Path) -> Option<Name> {
    let other = folder.join(FALLBACK);
    match fs::symlink_metadata(&other) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(_) => return Some(Name::Claude),
    }
    match (fs::canonicalize(read), fs::canonicalize(&other)) {
        (Ok(read), Ok(other)) if read == other => None,
        _ => Some(Name::Claude),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Instructions {
    name: Name,
    path: PathBuf,
    text: String,
    unread: Option<Name>,
}

impl Project {
    pub(crate) fn read(policy: ProjectFile, folder: &Path) -> Result<Self, Error> {
        match policy {
            ProjectFile::Skip => Ok(Self::Skipped),
            ProjectFile::Read => Presence::look(folder).map(Self::Looked),
        }
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::Looked(Presence::Found(found)) => Some(&found.path),
            Self::Looked(Presence::Absent { .. }) | Self::Skipped => None,
        }
    }

    pub(crate) fn name(&self) -> Option<Name> {
        match self {
            Self::Looked(Presence::Found(found)) => Some(found.name),
            Self::Looked(Presence::Absent { .. }) | Self::Skipped => None,
        }
    }

    pub(crate) fn notice(&self) -> Option<String> {
        let Self::Looked(Presence::Found(found)) = self else {
            return None;
        };
        match (found.name, found.unread) {
            (Name::Claude, _) => Some(format!(
                "the project file is {FALLBACK}, because this folder has no {NAME}: a line in it that imports another file (`@path`) is not followed, the model gets the line and not the file"
            )),
            (Name::Agents, Some(other)) => Some(format!(
                "the project file is {NAME}; the {} beside it was not read",
                other.file()
            )),
            (Name::Agents, None) => None,
        }
    }

    pub(crate) fn system_text(&self) -> Option<String> {
        match self {
            Self::Looked(Presence::Found(found)) if !found.text.trim().is_empty() => {
                Some(found.text.clone())
            }
            Self::Looked(Presence::Found(_) | Presence::Absent { .. }) | Self::Skipped => None,
        }
    }
}

fn dangling(path: PathBuf) -> Error {
    match fs::read_link(&path) {
        Ok(target) => Error::DanglingLink { path, target },
        Err(error) => Error::Unreadable { path, error },
    }
}

fn read(file: File, path: PathBuf, name: Name) -> Result<Instructions, Error> {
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
        Ok(text) => Ok(Instructions {
            name,
            path,
            text,
            unread: None,
        }),
        Err(error) => Err(Error::NotUtf8 {
            path,
            valid_up_to: error.utf8_error().valid_up_to(),
        }),
    }
}

#[derive(Debug)]
pub(crate) enum Error {
    Unreadable { path: PathBuf, error: io::Error },
    NotAFile { path: PathBuf },
    DanglingLink { path: PathBuf, target: PathBuf },
    TooLarge { path: PathBuf },
    NotUtf8 { path: PathBuf, valid_up_to: usize },
}

impl Error {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Unreadable { path, .. }
            | Self::NotAFile { path }
            | Self::DanglingLink { path, .. }
            | Self::TooLarge { path }
            | Self::NotUtf8 { path, .. } => path,
        }
    }

    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Unreadable { .. } => "project_file_unreadable",
            Self::NotAFile { .. } => "project_file_not_a_file",
            Self::DanglingLink { .. } => "project_file_dangling_link",
            Self::TooLarge { .. } => "project_file_too_large",
            Self::NotUtf8 { .. } => "project_file_not_utf8",
        }
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asker {
    CommandLine,
    OpenChat,
}

impl Error {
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
