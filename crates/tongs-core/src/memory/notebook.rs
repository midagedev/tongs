use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::FILE_MAX;
use super::error::{MemoryError, NAMED};
use super::line::{Day, Line, NoteText, Scope};
use crate::store::HistoryKey;
use crate::store::dir::durable::sync_dir;
use crate::store::dir::history::Held;
use crate::store::dir::{create_private, private_dir};

const USER_FILE: &str = "user.md";

const FOLDERS: &str = "projects";

const LOCK: &str = "lock";

// PIN(2026-12-12): design value, as the file tools' (`TEMP_ATTEMPTS`): two writers to one folder at once is the only way to
// need a second name, and the lock keeps even that to one.
const TEMP_ATTEMPTS: u32 = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Places {
    user: PathBuf,
    folder: PathBuf,
    lock: PathBuf,
}

impl Places {
    #[must_use]
    pub fn of(dir: &Path, key: &HistoryKey) -> Self {
        Self {
            user: dir.join(USER_FILE),
            folder: dir.join(FOLDERS).join(format!("{}.md", key.as_str())),
            lock: dir.join(LOCK),
        }
    }

    #[must_use]
    pub fn file(&self, scope: Scope) -> &Path {
        match scope {
            Scope::Folder => &self.folder,
            Scope::User => &self.user,
        }
    }

    #[must_use]
    pub fn shown(&self, scope: Scope) -> String {
        self.file(scope).display().to_string()
    }

    pub fn prepare(&self, scope: Scope) -> Result<&Path, MemoryError> {
        let path = self.file(scope);
        let dir = path.parent().unwrap_or(path);
        private_dir(dir, true)
            .map_err(|error| io_error("create", &dir.display().to_string(), &error))?;
        Ok(path)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    rows: Vec<String>,
    bytes: usize,
}

impl Notes {
    pub fn read(path: &Path) -> Result<Self, MemoryError> {
        let shown = path.display().to_string();
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(io_error("read", &shown, &error)),
        };
        let size = bytes.len();
        let text =
            String::from_utf8(bytes).map_err(|_not_utf8| MemoryError::NotText { file: shown })?;
        Ok(Self {
            rows: text.lines().map(str::to_owned).collect(),
            bytes: size,
        })
    }

    pub fn within_bound(self, path: &Path) -> Result<Self, MemoryError> {
        if self.bytes > FILE_MAX {
            return Err(MemoryError::FileTooLarge {
                file: path.display().to_string(),
                bytes: self.bytes,
            });
        }
        Ok(self)
    }

    pub fn lines(&self) -> impl Iterator<Item = Line> + '_ {
        self.rows
            .iter()
            .filter(|row| !row.trim().is_empty())
            .map(|row| Line::of_file(row))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.lines().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines().next().is_none()
    }

    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    fn oldest(&self) -> Vec<String> {
        self.lines()
            .take(NAMED)
            .map(|line| line.text().to_owned())
            .collect()
    }

    fn appended(&self, line: &Line) -> String {
        let mut next = join(&self.rows);
        next.push_str(line.as_str());
        next.push('\n');
        next
    }

    fn without(&self, index: usize) -> String {
        let kept: Vec<String> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(at, _row)| *at != index)
            .map(|(_at, row)| row.clone())
            .collect();
        join(&kept)
    }
}

fn join(rows: &[String]) -> String {
    let mut text = String::new();
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    text
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    Written,
    AlreadySaved,
}

pub type Today = Arc<dyn Fn() -> Option<Day> + Send + Sync>;

#[derive(Clone)]
pub struct Notebook {
    places: Places,
    today: Today,
}

impl fmt::Debug for Notebook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notebook")
            .field("places", &self.places)
            .finish_non_exhaustive()
    }
}

impl Notebook {
    #[must_use]
    pub fn new(places: Places, today: Today) -> Self {
        Self { places, today }
    }

    #[must_use]
    pub fn places(&self) -> &Places {
        &self.places
    }

    pub fn read(&self, scope: Scope) -> Result<Notes, MemoryError> {
        let path = self.places.file(scope);
        Notes::read(path)?.within_bound(path)
    }

    pub fn save(&self, scope: Scope, text: &NoteText) -> Result<Saved, MemoryError> {
        let _held = self.lock()?;
        let path = self.places.file(scope);
        let notes = Notes::read(path)?;
        if notes.lines().any(|line| line.text() == text.as_str()) {
            return Ok(Saved::AlreadySaved);
        }
        let day = (self.today)().ok_or(MemoryError::NoDate)?;
        let next = notes.appended(&Line::saved(&day, text));
        if next.len() > FILE_MAX {
            return Err(MemoryError::Full {
                scope,
                bytes: notes.bytes(),
                over: next.len() - FILE_MAX,
                oldest: notes.oldest(),
            });
        }
        replace(path, next.as_bytes())?;
        Ok(Saved::Written)
    }

    pub fn forget(&self, scope: Scope, text: &NoteText) -> Result<(), MemoryError> {
        let _held = self.lock()?;
        let path = self.places.file(scope);
        let notes = Notes::read(path)?;
        let hits: Vec<usize> = notes
            .rows
            .iter()
            .enumerate()
            .filter(|(_at, row)| Line::of_file(row).text() == text.as_str())
            .map(|(at, _row)| at)
            .collect();
        match hits.as_slice() {
            [] => Err(MemoryError::NoSuchNote {
                scope,
                near: near(&notes, text),
                notes: notes.len(),
            }),
            [only] => replace(path, notes.without(*only).as_bytes()),
            [..] => Err(MemoryError::SeveralNotes {
                scope,
                count: hits.len(),
            }),
        }
    }

    fn lock(&self) -> Result<Held, MemoryError> {
        let shown = self.places.lock.display().to_string();
        let failed = |error: &io::Error| io_error("lock", &shown, error);
        let dir = self.places.lock.parent().unwrap_or(&self.places.lock);
        private_dir(dir, true).map_err(|error| failed(&error))?;
        let file = match create_private(&self.places.lock) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.places.lock)
                .map_err(|error| failed(&error))?,
            Err(error) => return Err(failed(&error)),
        };
        file.lock().map_err(|error| failed(&error))?;
        Ok(Held(file))
    }
}

fn near(notes: &Notes, text: &NoteText) -> Vec<String> {
    let holding: Vec<String> = notes
        .lines()
        .filter(|line| line.text().contains(text.as_str()))
        .take(NAMED)
        .map(|line| line.text().to_owned())
        .collect();
    if holding.is_empty() {
        notes.oldest()
    } else {
        holding
    }
}

fn replace(path: &Path, bytes: &[u8]) -> Result<(), MemoryError> {
    let shown = path.display().to_string();
    let failed = |error: &io::Error| io_error("write", &shown, error);
    let dir = path.parent().unwrap_or(path);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    private_dir(dir, true).map_err(|error| failed(&error))?;
    let (temporary, mut file) = temporary(dir, &name).map_err(|error| failed(&error))?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temporary, path));
    drop(file);
    if let Err(error) = written {
        // WHY: the error that matters is the write's own; a temporary file that stays is a harmless leftover beside the file.
        fs::remove_file(&temporary).ok();
        return Err(failed(&error));
    }
    sync_dir(dir).map_err(|error| failed(&error))?;
    Ok(())
}

fn temporary(dir: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    for attempt in 0..TEMP_ATTEMPTS {
        let path = dir.join(format!(".{name}.tongs-{attempt}"));
        match create_private(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn io_error(op: &'static str, file: &str, error: &io::Error) -> MemoryError {
    MemoryError::Io {
        op,
        file: file.to_owned(),
        kind: error.kind(),
    }
}
