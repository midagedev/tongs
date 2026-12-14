use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::durable::let_go;
use super::{DirStore, digest_name, facts_error as at};
use crate::BoxFuture;
use crate::store::{StoreError, StoreOp};

const HISTORY: &str = "history";

// PIN(2026-12-11): design value. A prompt that long is a pasted file or log, which nobody recalls with Up; at 1000 entries
// of this size the composer's history is about 4 MiB.
pub const ENTRY_MAX: usize = 4096;

// PIN(2026-12-11): design value. About a thousand prompts of typical length fit in it, which is what the composer holds.
pub const FILE_MAX: u64 = 1024 * 1024;

const READ_MAX: u64 = 2 * FILE_MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryKey(String);

impl HistoryKey {
    #[must_use]
    pub fn of_folder(folder: &str) -> HistoryKey {
        HistoryKey(digest_name(folder.as_bytes()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recalled {
    pub entries: Vec<String>,
    pub unreadable: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appended {
    Written,
    TooLong { bytes: usize },
}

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
            break;
        }
        match serde_json::from_slice::<String>(piece) {
            Ok(entry) => entries.push(entry),
            Err(_not_a_string) => *unreadable += 1,
        }
    }
}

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

pub(crate) struct Held(pub(crate) File);

impl Drop for Held {
    fn drop(&mut self) {
        let_go(&self.0);
    }
}

#[cfg(unix)]
fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600)
}

#[cfg(not(unix))]
fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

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
        encoded.insert(0, b'\n');
    }
    file.write_all(&encoded).map_err(at(op, &files.current))?;
    Ok(Appended::Written)
}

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
