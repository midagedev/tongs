//! [`DirStore`]: one directory a session, `<root>/<session id>/journal.jsonl` and `lock` (design §3.5).
//!
//! A session's `lock` file holds the record of the [`Holder`] that took the lock last (`<pid> <token>`), so that a
//! refused
//! take says whether the lock is held by this store's own holder, which is this process, or by another.
//!
//! File work runs on tokio's blocking pool (R19). Each session has a gate, an async mutex whose owned guard moves
//! into the blocking task: a task holds it until its file work is done, even when the future that started it was
//! dropped, and the next operation on that session waits for it. So a dropped append is whole before any later
//! read, append or truncate begins, or it never started.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use tokio::sync::Mutex as Gate;

use ring::digest::{SHA256, digest};

use super::{
    Durability, FIRST_LINE_MAX, FactStore, Holder, Store, StoreError, StoreLock, StoreOp,
    first_line_within_bound,
};
use crate::BoxFuture;
use crate::engine::EngineId;
use crate::facts::EngineFacts;
use crate::hex;
use crate::ids::SessionId;
use crate::units::Bytes;

/// The journal's file name inside a session's directory.
const JOURNAL: &str = "journal.jsonl";
/// The lock file's name inside a session's directory.
const LOCK: &str = "lock";
/// The prefix of a session directory being made; the rename into place drops it.
const TEMPORARY: &str = ".tmp-";
/// The directory of fact files under the root: not a session id, so `list` passes it by.
const FACTS: &str = "facts";

/// Sessions as directories under a root the host gives. The root is made on the first `create`; a missing root
/// lists no sessions.
#[derive(Debug)]
pub struct DirStore {
    /// The directory that holds one directory a session.
    root: PathBuf,
    /// What this process calls itself in a lock file: written when this store takes a lock, and what a refused take
    /// compares the file's holder with.
    holder: Holder,
    /// Each session's gate, made on first use (R9: shared by every task of the store).
    gates: Mutex<BTreeMap<SessionId, Arc<Gate<()>>>>,
}

impl DirStore {
    /// A store under `root` whose locks name `holder`: the process's one holder, made at the top of its `main` and
    /// given
    /// to every store it opens, so that a lock one of them took is this process's to the others. Nothing is read or
    /// made
    /// until the first operation.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, holder: Holder) -> Self {
        Self {
            root: root.into(),
            holder,
            gates: Mutex::new(BTreeMap::new()),
        }
    }

    /// The root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Session `id`'s directory.
    fn session_dir(&self, id: &SessionId) -> PathBuf {
        self.root.join(id.to_string())
    }

    /// Session `id`'s gate.
    fn gate(&self, id: &SessionId) -> Arc<Gate<()>> {
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(gates.entry(*id).or_default())
    }

    /// Runs `work` on the blocking pool, holding session `id`'s gate (when given) until `work` returns.
    async fn blocking<T: Send + 'static>(
        &self,
        id: Option<SessionId>,
        op: StoreOp,
        work: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let runtime = Handle::try_current().map_err(|_outside| StoreError::NoRuntime)?;
        let held = match id {
            Some(id) => Some(self.gate(&id).lock_owned().await),
            None => None,
        };
        runtime
            .spawn_blocking(move || {
                let _held = held;
                work()
            })
            .await
            .map_err(|_join| StoreError::ShutDown { op })?
    }
}

/// The error for `op` on `path`, naming the session when the file is missing.
fn io_error(
    op: StoreOp,
    path: &Path,
    session: SessionId,
) -> impl FnOnce(io::Error) -> StoreError + use<> {
    let path = path.to_path_buf();
    move |source| {
        if source.kind() == io::ErrorKind::NotFound && op != StoreOp::Create {
            StoreError::NotFound { session }
        } else {
            StoreError::Io { op, path, source }
        }
    }
}

/// Syncs a directory, so a rename or a new file in it survives a crash. Windows has no directory handle to sync;
/// there a rename is durable once `MoveFileEx` returns.
fn sync_dir(path: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(path)?.sync_all()
    } else {
        Ok(())
    }
}

/// Makes session `id` under `root`: the temporary directory, the journal (synced), the lock file, then the rename.
fn create_session(root: &Path, id: SessionId, lines: &[u8]) -> Result<(), StoreError> {
    let at = |path: &Path| io_error(StoreOp::Create, path, id);
    fs::create_dir_all(root).map_err(at(root))?;
    let target = root.join(id.to_string());
    if fs::symlink_metadata(&target).is_ok() {
        return Err(StoreError::Exists { session: id });
    }
    let temporary = root.join(format!("{TEMPORARY}{id}"));
    if fs::symlink_metadata(&temporary).is_ok() {
        // Only a `create` of this same id makes this name; one that crashed left it, and it holds no session.
        fs::remove_dir_all(&temporary).map_err(at(&temporary))?;
    }
    fs::create_dir(&temporary).map_err(at(&temporary))?;
    let journal = temporary.join(JOURNAL);
    let mut file = File::create_new(&journal).map_err(at(&journal))?;
    file.write_all(lines).map_err(at(&journal))?;
    file.sync_all().map_err(at(&journal))?;
    let lock = temporary.join(LOCK);
    File::create_new(&lock).map_err(at(&lock))?;
    sync_dir(&temporary).map_err(at(&temporary))?;
    fs::rename(&temporary, &target).map_err(at(&target))?;
    sync_dir(root).map_err(at(root))
}

/// Writes `holder`'s record into the lock file whose lock `file` just took, so that a refusal can say who holds it. The
/// file keeps the record after the lock is let go: it names the holder that took the lock last, and that is what lets a
/// copy of the descriptor in a child between `fork` and `exec` be told apart from another client. In the instant
/// between
/// another holder's take and its write the file still names the holder before it, and a refusal read then names that
/// one; the instant is the two calls below.
fn record_holder(file: &mut File, holder: Holder) -> io::Result<()> {
    file.set_len(0)?;
    file.write_all(holder.record().as_bytes())
}

/// The refusal of a lock another description holds: [`StoreError::HeldHere`] when the file names `ours`, this process's
/// holder, as the last that took it, else [`StoreError::Locked`] with the holder's pid when the file names one. A
/// process
/// holds the lock through a handle it dropped only while a child it was starting has a copy of the descriptor (a `fork`
/// keeps every descriptor until the child's `exec`), and then the file still names it. A file that does not name a
/// holder (empty, cut short, from an earlier build, not a record, too long, or unreadable: [`Holder::read`]) names
/// nobody, and the refusal keeps the words that say another client: it is never `HeldHere` on a guess. The read is
/// bounded.
fn refusal(file: &mut File, id: SessionId, ours: Holder) -> StoreError {
    match Holder::read(file) {
        Ok(theirs) if theirs.token() == ours.token() => StoreError::HeldHere { session: id },
        Ok(theirs) => StoreError::Locked {
            session: id,
            holder: Some(theirs.pid()),
        },
        Err(_unnamed) => StoreError::Locked {
            session: id,
            holder: None,
        },
    }
}

/// The first line of `source` with its newline, or all of it when it has none; reads at most one byte past
/// [`FIRST_LINE_MAX`], so a file with no line end is not held whole.
fn first_line_of(source: impl Read) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    BufReader::new(source.take(FIRST_LINE_MAX.get() + 1)).read_until(b'\n', &mut line)?;
    Ok(line)
}

impl Store for DirStore {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let (root, id, lines) = (self.root.clone(), *id, lines.to_vec());
        Box::pin(self.blocking(Some(id), StoreOp::Create, move || {
            create_session(&root, id, &lines)
        }))
    }

    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        let (path, id) = (self.session_dir(id).join(JOURNAL), *id);
        Box::pin(self.blocking(Some(id), StoreOp::Read, move || {
            fs::read(&path).map_err(io_error(StoreOp::Read, &path, id))
        }))
    }

    fn read_first_line<'a>(
        &'a self,
        id: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        let (path, id) = (self.session_dir(id).join(JOURNAL), *id);
        Box::pin(self.blocking(Some(id), StoreOp::Read, move || {
            let error = io_error(StoreOp::Read, &path, id);
            let file = File::open(&path).map_err(error)?;
            let line = first_line_of(file).map_err(io_error(StoreOp::Read, &path, id))?;
            first_line_within_bound(id, line)
        }))
    }

    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let (path, id, lines) = (self.session_dir(id).join(JOURNAL), *id, lines.to_vec());
        Box::pin(self.blocking(Some(id), StoreOp::Append, move || {
            let error = || io_error(StoreOp::Append, &path, id);
            let mut file = OpenOptions::new()
                .append(true)
                .open(&path)
                .map_err(error())?;
            file.write_all(&lines).map_err(error())?;
            if durability == Durability::Synced {
                file.sync_data().map_err(error())?;
            }
            Ok(())
        }))
    }

    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let (path, id) = (self.session_dir(id).join(JOURNAL), *id);
        Box::pin(self.blocking(Some(id), StoreOp::Truncate, move || {
            let error = || io_error(StoreOp::Truncate, &path, id);
            let file = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(error())?;
            let current = Bytes::new(file.metadata().map_err(error())?.len());
            if len > current {
                return Err(StoreError::BadLength {
                    session: id,
                    to: len,
                    len: current,
                });
            }
            file.set_len(len.get()).map_err(error())?;
            file.sync_all().map_err(error())
        }))
    }

    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        let (path, id, holder) = (self.session_dir(id).join(LOCK), *id, self.holder);
        Box::pin(self.blocking(Some(id), StoreOp::Lock, move || {
            let error = || io_error(StoreOp::Lock, &path, id);
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .map_err(error())?;
            match file.try_lock() {
                Ok(()) => {
                    record_holder(&mut file, holder).map_err(error())?;
                    Ok(StoreLock::new(file))
                }
                Err(TryLockError::WouldBlock) => Err(refusal(&mut file, id, holder)),
                Err(TryLockError::Error(source)) => Err(error()(source)),
            }
        }))
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        let root = self.root.clone();
        Box::pin(self.blocking(None, StoreOp::List, move || list_sessions(&root)))
    }
}

/// The session directories under `root`, in id order. A name that is not a session id (a temporary directory, a file
/// the host keeps beside them) is not a session; a missing root holds none.
fn list_sessions(root: &Path) -> Result<Vec<SessionId>, StoreError> {
    let error = |source| StoreError::Io {
        op: StoreOp::List,
        path: root.to_path_buf(),
        source,
    };
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(error(source)),
    };
    let mut sessions = Vec::new();
    for entry in entries {
        let entry = entry.map_err(error)?;
        let is_dir = entry.file_type().map_err(error)?.is_dir();
        let id = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok());
        if let (true, Some(id)) = (is_dir, id) {
            sessions.push(id);
        }
    }
    sessions.sort_unstable();
    Ok(sessions)
}

impl DirStore {
    /// `engine`'s fact file: `<root>/facts/<SHA-256 of the id's JSON, hex>.json`. The id is in the file too, and a read
    /// checks it, so two ids that hashed alike would be refused, never mixed.
    fn facts_path(&self, engine: &EngineId) -> PathBuf {
        // An id of three strings always serializes.
        let id = serde_json::to_vec(engine).unwrap_or_default();
        let mut name = [0_u8; 64];
        hex::encode_into(digest(&SHA256, &id).as_ref(), &mut name);
        let name = std::str::from_utf8(&name).unwrap_or_default();
        self.root.join(FACTS).join(format!("{name}.json"))
    }
}

/// The error for fact-file work `op` on `path`.
fn facts_error(op: StoreOp, path: &Path) -> impl FnOnce(io::Error) -> StoreError + use<> {
    let path = path.to_path_buf();
    move |source| StoreError::Io { op, path, source }
}

/// Replaces the file at `path` with `bytes`: written under a temporary name in the same directory, synced, renamed
/// over it, the directory synced. The name carries `holder`'s pid and token, so two processes that replace one file at
/// once, a pid they share included, write two temporary files and not one.
fn replace_file(path: &Path, bytes: &[u8], holder: Holder) -> Result<(), StoreError> {
    let at = |path: &Path| facts_error(StoreOp::WriteFacts, path);
    let dir = path.parent().unwrap_or(path);
    fs::create_dir_all(dir).map_err(at(dir))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let temporary = dir.join(format!(
        "{TEMPORARY}{}-{}-{name}",
        holder.pid(),
        holder.token()
    ));
    let mut file = File::create(&temporary).map_err(at(&temporary))?;
    file.write_all(bytes).map_err(at(&temporary))?;
    file.sync_all().map_err(at(&temporary))?;
    fs::rename(&temporary, path).map_err(at(path))?;
    sync_dir(dir).map_err(at(dir))
}

impl FactStore for DirStore {
    fn read_facts<'a>(
        &'a self,
        engine: &'a EngineId,
    ) -> BoxFuture<'a, Result<Option<EngineFacts>, StoreError>> {
        let (path, engine) = (self.facts_path(engine), engine.clone());
        Box::pin(self.blocking(None, StoreOp::ReadFacts, move || {
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(source) => return Err(facts_error(StoreOp::ReadFacts, &path)(source)),
            };
            EngineFacts::from_file(&bytes, &engine)
                .map(Some)
                .map_err(|why| StoreError::BadFacts {
                    place: path.display().to_string(),
                    why,
                })
        }))
    }

    fn write_facts<'a>(
        &'a self,
        engine: &'a EngineId,
        facts: &'a EngineFacts,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let (path, bytes, holder) = (self.facts_path(engine), facts.to_file(engine), self.holder);
        Box::pin(self.blocking(None, StoreOp::WriteFacts, move || {
            replace_file(&path, &bytes, holder)
        }))
    }
}

#[cfg(test)]
mod tests;
