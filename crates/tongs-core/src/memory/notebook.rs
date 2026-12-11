//! The two notes files and what is done to them: read, save one line, forget one line (design §7.7).
//!
//! A file is plain text the person owns. A save or a forget reads the file, changes it in memory and writes the whole
//! of it again under a temporary name, synced and renamed over the file, so a reader sees the file before or after and
//! never half of it; the folder of the files holds one lock file that orders the read-and-write of two chats (or a chat
//! and a run) that save at once. A reader that is not a writer takes no lock: the rename leaves it a whole file.
//!
//! Everything here is blocking file work: a host calls it from a blocking thread (R19).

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

/// The notes file of the person, in the memory folder: what every folder shares.
const USER_FILE: &str = "user.md";

/// The folder of the notes files of the work folders, in the memory folder: one file a folder, named by its key.
const FOLDERS: &str = "projects";

/// The lock file of the memory folder.
const LOCK: &str = "lock";

/// Temporary names tried before giving up: a collision is another writer's temporary file in flight.
// PIN(2026-12-12): design value, as the file tools' (`TEMP_ATTEMPTS`): two writers to one folder at once is the only way to
// need a second name, and the lock keeps even that to one.
const TEMP_ATTEMPTS: u32 = 64;

/// Where the two notes files are: the memory folder `<state>/memory`, `user.md` in it, and `projects/<key>.md` for this
/// work folder, where the key is the one that names the folder's prompt history ([`HistoryKey`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Places {
    user: PathBuf,
    folder: PathBuf,
    lock: PathBuf,
}

impl Places {
    /// The places under the memory folder `dir` for the work folder `key` names.
    #[must_use]
    pub fn of(dir: &Path, key: &HistoryKey) -> Self {
        Self {
            user: dir.join(USER_FILE),
            folder: dir.join(FOLDERS).join(format!("{}.md", key.as_str())),
            lock: dir.join(LOCK),
        }
    }

    /// The file of `scope`.
    #[must_use]
    pub fn file(&self, scope: Scope) -> &Path {
        match scope {
            Scope::Folder => &self.folder,
            Scope::User => &self.user,
        }
    }

    /// The file of `scope` as a person reads it in a card or a refusal.
    #[must_use]
    pub fn shown(&self, scope: Scope) -> String {
        self.file(scope).display().to_string()
    }

    /// The file of `scope`, with the folder it is in made when it is not there (readable by its owner alone), so that an
    /// editor the person starts on it can save it.
    ///
    /// # Errors
    ///
    /// [`MemoryError::Io`] when the folder cannot be made.
    pub fn prepare(&self, scope: Scope) -> Result<&Path, MemoryError> {
        let path = self.file(scope);
        let dir = path.parent().unwrap_or(path);
        private_dir(dir, true)
            .map_err(|error| io_error("create", &dir.display().to_string(), &error))?;
        Ok(path)
    }
}

/// What one notes file holds: its lines as the file has them, and its size on the disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    /// Every line of the file without its line end, blank ones too: a rewrite keeps what the person wrote.
    rows: Vec<String>,
    /// The file's size in bytes.
    bytes: usize,
}

impl Notes {
    /// The notes of the file `path`; a file that is not there holds none.
    ///
    /// # Errors
    ///
    /// [`MemoryError::NotText`] for a file that is not UTF-8, [`MemoryError::Io`] for a file that cannot be read.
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

    /// These notes if the file was within [`FILE_MAX`] bytes: what a session starts with is the file whole or nothing, so
    /// a file over the bound is refused by name where a note would cut it.
    ///
    /// # Errors
    ///
    /// [`MemoryError::FileTooLarge`] naming `path`.
    pub fn within_bound(self, path: &Path) -> Result<Self, MemoryError> {
        if self.bytes > FILE_MAX {
            return Err(MemoryError::FileTooLarge {
                file: path.display().to_string(),
                bytes: self.bytes,
            });
        }
        Ok(self)
    }

    /// The lines that say something: every line but a blank one, in file order (oldest first).
    pub fn lines(&self) -> impl Iterator<Item = Line> + '_ {
        self.rows
            .iter()
            .filter(|row| !row.trim().is_empty())
            .map(|row| Line::of_file(row))
    }

    /// How many lines say something.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lines().count()
    }

    /// Whether no line says anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines().next().is_none()
    }

    /// The file's size in bytes as it was read.
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    /// The texts of the oldest lines, as many as a refusal names (`NAMED`).
    fn oldest(&self) -> Vec<String> {
        self.lines()
            .take(NAMED)
            .map(|line| line.text().to_owned())
            .collect()
    }

    /// The file's bytes with `line` after its last line.
    fn appended(&self, line: &Line) -> String {
        let mut next = join(&self.rows);
        next.push_str(line.as_str());
        next.push('\n');
        next
    }

    /// The file's bytes without the row at `index`.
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

/// `rows` as a file: each row and its line end, so a file that holds none is empty.
fn join(rows: &[String]) -> String {
    let mut text = String::new();
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    text
}

/// What a save did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    /// The line is the file's last.
    Written,
    /// A line of the file already says exactly that: nothing was written.
    AlreadySaved,
}

/// The seat a note's date comes from: the host's day, in UTC, so a test says what day it is and the library reads no clock
/// (R18). `None` is a clock whose year a date cannot hold; a save then refuses by name and writes nothing.
pub type Today = Arc<dyn Fn() -> Option<Day> + Send + Sync>;

/// The two notes files of a session and the day a saved line gets.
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
    /// A notebook over `places`, dating what it saves by `today`.
    #[must_use]
    pub fn new(places: Places, today: Today) -> Self {
        Self { places, today }
    }

    /// Where the files are.
    #[must_use]
    pub fn places(&self) -> &Places {
        &self.places
    }

    /// What the file of `scope` holds, for the note a new session is told: the file whole, or refused by name when it is
    /// over [`FILE_MAX`] bytes (a note cut short would hide what it holds), not UTF-8 text or not readable. A file that is
    /// not there holds none.
    ///
    /// # Errors
    ///
    /// [`MemoryError::FileTooLarge`], [`MemoryError::NotText`] or [`MemoryError::Io`].
    pub fn read(&self, scope: Scope) -> Result<Notes, MemoryError> {
        let path = self.places.file(scope);
        Notes::read(path)?.within_bound(path)
    }

    /// Saves `text` as the newest line of the file of `scope`: `- YYYY-MM-DD text`, the day from the seat. A line of the
    /// file that says exactly that already is [`Saved::AlreadySaved`] and nothing is written.
    ///
    /// # Errors
    ///
    /// [`MemoryError::Full`] when the file would pass [`FILE_MAX`] bytes, with its oldest lines; the read and write errors
    /// of the file ([`MemoryError::NotText`], [`MemoryError::Io`]).
    ///
    /// # Cancel safety
    ///
    /// Blocking: it is not cancelled. The file is whole before and after the one rename that changes it.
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

    /// Removes the one line of the file of `scope` whose text is exactly `text`.
    ///
    /// # Errors
    ///
    /// [`MemoryError::NoSuchNote`] for none, with the lines that hold the text (else the oldest); [`MemoryError::SeveralNotes`]
    /// for more than one, none removed; the read and write errors of the file.
    ///
    /// # Cancel safety
    ///
    /// As [`Notebook::save`].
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

    /// The lock on the memory folder, exclusive, waiting for a chat that holds it. The folder and the lock file are made
    /// when they are not there, readable by their owner alone.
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

/// The texts of the lines that hold `text`, at most as many as a refusal names (`NAMED`); with none, the oldest lines.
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

/// Replaces the file `path` with `bytes`: written under a temporary name in the same folder, synced, renamed over it, the
/// folder synced; the folders above the file are made when they are not there, readable by their owner alone, and the new
/// file is readable and writable by its owner alone. A write that fails removes its temporary file.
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
        // The error that matters is the write's own; a temporary file that stays is a harmless leftover beside the file.
        fs::remove_file(&temporary).ok();
        return Err(failed(&error));
    }
    sync_dir(dir).map_err(|error| failed(&error))?;
    Ok(())
}

/// A new private file in `dir` named `.<name>.tongs-<n>` for the first `n` that is not taken.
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

/// The named error for a failed file-system call.
fn io_error(op: &'static str, file: &str, error: &io::Error) -> MemoryError {
    MemoryError::Io {
        op,
        file: file.to_owned(),
        kind: error.kind(),
    }
}
