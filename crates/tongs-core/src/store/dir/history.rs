//! The prompt history of a project, kept beside the journals: `<root>/history/<key>.jsonl`, one JSON string a line, one
//! line a prompt, oldest first.
//!
//! The file is only appended to. A write is one `write_all` of one whole line (`"..."` and a newline, at most
//! [`ENTRY_MAX`] bytes of text before it is escaped) made under the exclusive lock of `<key>.lock`, which every chat
//! of the project takes for that one write and no longer: two chats appending at once never interleave a line, and
//! nothing is read, edited and written back. A write that finds the file not ending in a newline (a line a crash or a
//! full disk cut) first writes one, in the same `write_all`, so the new prompt starts a line of its own and the
//! fragment stays one line that cannot be read. A reader takes the same lock, shared, for the read of the two files, so
//! it never reads across a rotation; a last line with no newline is a write in flight or one a crash cut, and is not
//! read; a complete line that is not a JSON string is skipped and counted, never guessed at.
//!
//! The file is bounded without being rewritten. A write that finds the file at [`FILE_MAX`] bytes or more renames it
//! to `<key>.jsonl.1` (replacing the older one) before it appends, so a project's history is at most two files of about
//! [`FILE_MAX`] bytes each, and a read takes the newest lines of the older file then the newer. The prompt text is
//! plain text on the disk: anything typed and sent is in it, which is why on Unix the directory is made `0700` and the
//! files `0600`. Only what this module makes gets those modes: a directory or a file that is already there keeps the
//! mode it has.
//!
//! The key is the SHA-256 of the project's folder as the chat names it ([`HistoryKey::of_folder`]), so one project's
//! prompts are another's only when the folder is.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::{DirStore, digest_name, facts_error as at};
use crate::BoxFuture;
use crate::store::{StoreError, StoreOp};

/// The directory of history files under the root: not a session id, so `list` passes it by.
const HISTORY: &str = "history";

/// The most bytes of a prompt's text that are kept: a longer prompt is sent as ever and is not remembered.
// PIN(2026-12-11): design value. A prompt that long is a pasted file or log, which nobody recalls with Up; at 1000 entries
// of this size the composer's history is about 4 MiB.
pub const ENTRY_MAX: usize = 4096;

/// The size at which a write moves the file aside: the history of a project is at most about twice this on the disk.
// PIN(2026-12-11): design value. About a thousand prompts of typical length fit in it, which is what the composer holds.
pub const FILE_MAX: u64 = 1024 * 1024;

/// The most bytes read from the end of one history file: a file that has grown past this by hand is read from its tail.
const READ_MAX: u64 = 2 * FILE_MAX;

/// Which project's history: the SHA-256 of its folder, in hex.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryKey(String);

impl HistoryKey {
    /// The key of the project whose work folder is named `folder` (as the chat names it: the same text every time).
    #[must_use]
    pub fn of_folder(folder: &str) -> HistoryKey {
        HistoryKey(digest_name(folder.as_bytes()))
    }

    /// The key's text, which names the files.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What reading a project's history found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recalled {
    /// The newest prompts, oldest first.
    pub entries: Vec<String>,
    /// Complete lines that are not a prompt (not a JSON string), skipped.
    pub unreadable: usize,
}

/// What an append did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appended {
    /// The prompt is the file's last line.
    Written,
    /// The prompt is longer than [`ENTRY_MAX`]: nothing was written.
    TooLong {
        /// Its length in bytes.
        bytes: usize,
    },
}

/// The files of one project's history.
struct Files {
    dir: PathBuf,
    current: PathBuf,
    older: PathBuf,
    lock: PathBuf,
}

impl Files {
    fn of(root: &Path, key: &HistoryKey) -> Files {
        let dir = root.join(HISTORY);
        Files {
            current: dir.join(format!("{}.jsonl", key.as_str())),
            older: dir.join(format!("{}.jsonl.1", key.as_str())),
            lock: dir.join(format!("{}.lock", key.as_str())),
            dir,
        }
    }
}

/// The bytes of `path` from its last [`READ_MAX`] on, and whether the front was cut. A missing file is empty.
fn read_tail(path: &Path) -> io::Result<(Vec<u8>, bool)> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), false)),
        Err(source) => return Err(source),
    };
    let len = file.metadata()?.len();
    let cut = len > READ_MAX;
    if cut {
        file.seek(SeekFrom::Start(len - READ_MAX))?;
    }
    let mut bytes = Vec::new();
    file.take(READ_MAX).read_to_end(&mut bytes)?;
    Ok((bytes, cut))
}

/// The prompts of `bytes`, appended to `entries`; complete lines that are not one add to `unreadable`. A cut front drops
/// the line it landed in; a last piece with no newline is not read.
fn lines_of(bytes: &[u8], front_cut: bool, entries: &mut Vec<String>, unreadable: &mut usize) {
    let mut rest = bytes;
    if front_cut {
        rest = match rest.iter().position(|&byte| byte == b'\n') {
            Some(end) => rest.get(end + 1..).unwrap_or_default(),
            None => return,
        };
    }
    let mut pieces = rest.split(|&byte| byte == b'\n').peekable();
    while let Some(piece) = pieces.next() {
        if pieces.peek().is_none() {
            // After the last newline: nothing, or a line still being written.
            break;
        }
        match serde_json::from_slice::<String>(piece) {
            Ok(entry) => entries.push(entry),
            Err(_not_a_string) => *unreadable += 1,
        }
    }
}

/// The newest `newest` prompts of the project's two files, read under the project's shared lock.
fn read_files(files: &Files, newest: usize) -> Result<Recalled, StoreError> {
    let _held = lock_reading(files)?;
    let mut entries = Vec::new();
    let mut unreadable = 0;
    for path in [&files.older, &files.current] {
        let (bytes, front_cut) = read_tail(path).map_err(at(StoreOp::ReadHistory, path))?;
        lines_of(&bytes, front_cut, &mut entries, &mut unreadable);
    }
    let skip = entries.len().saturating_sub(newest);
    entries.drain(..skip);
    Ok(Recalled {
        entries,
        unreadable,
    })
}

/// The lock on a lock file (a project's history lock file, or the memory folder's), exclusive for a write and shared for a
/// read, let go by name when this drops (a child forked meanwhile may hold a copy of the descriptor until its `exec`).
pub(crate) struct Held(pub(crate) File);

impl Drop for Held {
    fn drop(&mut self) {
        // A lock that cannot be let go here goes with the file's last copy.
        self.0.unlock().ok();
    }
}

/// `options` as a file only its owner may read and write, where the platform has such modes: what a new history file or
/// lock file is made with. A file that already exists keeps its mode.
#[cfg(unix)]
fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600)
}

#[cfg(not(unix))]
fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// Makes the history directory, and the folders above it that are not there, readable by its owner alone where the
/// platform has such modes. A folder that already exists keeps its mode.
#[cfg(unix)]
fn make_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn make_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// Takes the project's exclusive lock, waiting for the chat that holds it. The lock file is made when it is not there.
fn lock_appending(files: &Files) -> Result<Held, StoreError> {
    let op = StoreOp::AppendHistory;
    let lock = private(
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true),
    )
    .open(&files.lock)
    .map_err(at(op, &files.lock))?;
    lock.lock().map_err(at(op, &files.lock))?;
    Ok(Held(lock))
}

/// Takes the project's lock shared, waiting for a write that holds it exclusively: the read of the two files sees no
/// rotation between them. A project whose lock file is not there has never been written: `None`, and the files are read
/// as they stand (a lock file is not made by a read).
fn lock_reading(files: &Files) -> Result<Option<Held>, StoreError> {
    let op = StoreOp::ReadHistory;
    let lock = match OpenOptions::new().read(true).open(&files.lock) {
        Ok(lock) => lock,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(at(op, &files.lock)(source)),
    };
    lock.lock_shared().map_err(at(op, &files.lock))?;
    Ok(Some(Held(lock)))
}

/// Appends `line` as the project's newest prompt.
fn append_line(files: &Files, line: &str) -> Result<Appended, StoreError> {
    if line.len() > ENTRY_MAX {
        return Ok(Appended::TooLong { bytes: line.len() });
    }
    let op = StoreOp::AppendHistory;
    make_dir(&files.dir).map_err(at(op, &files.dir))?;
    let mut encoded = serde_json::to_vec(line)
        .map_err(io::Error::other)
        .map_err(at(op, &files.current))?;
    encoded.push(b'\n');
    let _held = lock_appending(files)?;
    let size = match fs::metadata(&files.current) {
        Ok(meta) => meta.len(),
        Err(source) if source.kind() == io::ErrorKind::NotFound => 0,
        Err(source) => return Err(at(op, &files.current)(source)),
    };
    if size >= FILE_MAX {
        fs::rename(&files.current, &files.older).map_err(at(op, &files.older))?;
    }
    let mut file = private(OpenOptions::new().create(true).append(true).read(true))
        .open(&files.current)
        .map_err(at(op, &files.current))?;
    if !ends_a_line(&mut file).map_err(at(op, &files.current))? {
        // The file ends in the fragment of a line that was cut: the prompt gets a line of its own.
        encoded.insert(0, b'\n');
    }
    file.write_all(&encoded).map_err(at(op, &files.current))?;
    Ok(Appended::Written)
}

/// Whether `file` is empty or ends in a newline, so that what is appended starts a line.
fn ends_a_line(file: &mut File) -> io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0_u8; 1];
    file.read_exact(&mut last)?;
    Ok(last == [b'\n'])
}

impl DirStore {
    /// The newest `newest` prompts of the project `key` names, oldest first, with how many lines could not be read. A
    /// project with no history reads as empty.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] when a history file exists and cannot be read.
    ///
    /// # Cancel safety
    ///
    /// Reads only: dropped, nothing has changed.
    pub fn read_history<'a>(
        &'a self,
        key: &'a HistoryKey,
        newest: usize,
    ) -> BoxFuture<'a, Result<Recalled, StoreError>> {
        let files = Files::of(&self.root, key);
        Box::pin(self.blocking(None, StoreOp::ReadHistory, move || {
            read_files(&files, newest)
        }))
    }

    /// Appends `line` to the history of the project `key` names: one line under the project's lock, the file moved aside
    /// first when it is already [`FILE_MAX`] bytes. A line over [`ENTRY_MAX`] bytes is not written ([`Appended::TooLong`]).
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] when the folder, the lock or the file cannot be made, locked or written.
    ///
    /// # Cancel safety
    ///
    /// Dropped before the write, nothing is written; a write that has started finishes on the blocking pool, so the file
    /// holds the whole line or none of it (a crash can cut it: a reader does not read a line with no newline).
    pub fn append_history<'a>(
        &'a self,
        key: &'a HistoryKey,
        line: &'a str,
    ) -> BoxFuture<'a, Result<Appended, StoreError>> {
        let (files, line) = (Files::of(&self.root, key), line.to_owned());
        Box::pin(self.blocking(None, StoreOp::AppendHistory, move || {
            append_line(&files, &line)
        }))
    }
}

#[cfg(test)]
mod tests;
