//! [`DirStore`]: one directory a session, `<root>/<session id>/journal.jsonl` and `lock` (design §3.5).
//!
//! A session's `lock` file holds the record of the [`Holder`] that took the lock last (`<pid> <token>`), so that a
//! refused
//! take says whether the lock is held by this store's own holder, which is this process, or by another.
//!
//! A session's images are its `blobs/<SHA-256 of the bytes, hex>` files ([`BlobStore`]), a directory of mode 0700 and
//! files of mode 0600 on Unix, written under the same gate as the journal's own operations.
//!
//! File work runs on tokio's blocking pool (R19). Each session has a gate, an async mutex whose owned guard moves
//! into the blocking task: a task holds it until its file work is done, even when the future that started it was
//! dropped, and the next operation on that session waits for it. So a dropped append is whole before any later
//! read, append or truncate begins, or it never started.

pub(crate) mod durable;
pub(crate) mod history;

pub use history::{Appended, ENTRY_MAX, FILE_MAX, HistoryKey, Recalled};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use tokio::sync::Mutex as Gate;

use ring::digest::{SHA256, digest};

use super::{
    BlobStore, ByteRange, Durability, FIRST_LINE_MAX, FactStore, Holder, Holding, Put,
    SnapshotStore, Store, StoreError, StoreLock, StoreOp, first_line_within_bound,
};
use crate::BoxFuture;
use crate::engine::EngineId;
use crate::facts::EngineFacts;
use crate::hex;
use crate::ids::{EntryId, SessionId};
use crate::image::{BlobHash, CheckedImage, Unavailability};
use crate::snapshot::BlobDigest;
use crate::units::Bytes;
use durable::{Durable, sync_dir};

/// The journal's file name inside a session's directory.
const JOURNAL: &str = "journal.jsonl";
/// The lock file's name inside a session's directory.
const LOCK: &str = "lock";
/// The prefix of a session directory being made; the rename into place drops it.
const TEMPORARY: &str = ".tmp-";
/// The directory of fact files under the root: not a session id, so `list` passes it by.
const FACTS: &str = "facts";
/// The directory of a session's image blobs, inside the session's own directory.
const BLOBS: &str = "blobs";
/// The directory of a session's working-tree snapshots, inside the session's own directory.
const SNAPSHOTS: &str = "snapshots";
/// The subdirectory holding per-entry snapshot manifests (`<entry_id>.json`).
const SNAPSHOT_NODES: &str = "nodes";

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

    /// Whether some process holds session `id`'s lock now, asked without taking it and without writing: a viewer's one
    /// way to tell a session that is open in another client from one nobody has. The answer is of the instant it was
    /// asked: ask before reading the journal, so a call the journal shows started and not answered is read against a
    /// lock that was held (or free) no later than the read. The probe takes the lock's shared side for the instant it
    /// takes to ask, so a client that opens the session in that instant may be refused as locked, as it would be by any
    /// other holder.
    ///
    /// # Errors
    ///
    /// [`StoreError::NoRuntime`] outside a tokio runtime; [`StoreError::ShutDown`] when the runtime is shutting down. A
    /// lock that cannot be asked is no error: it is [`Holding::Unreadable`].
    ///
    /// # Cancel safety
    ///
    /// It writes nothing; dropped, nothing happened.
    pub async fn holding(&self, id: &SessionId) -> Result<Holding, StoreError> {
        let path = self.session_dir(id).join(LOCK);
        self.blocking(Some(*id), StoreOp::Lock, move || {
            // R4 reason: a lock file that cannot be opened or asked names nobody; the reason is the variant, and the cause
            // would change nothing a viewer can do.
            let Ok(file) = OpenOptions::new().read(true).open(&path) else {
                return Ok(Holding::Unreadable);
            };
            Ok(match file.try_lock_shared() {
                Ok(()) => {
                    // Let go by name, as a session's lock is: a copy of the descriptor in a child keeps the lock otherwise.
                    // R4 reason: the lock was free when asked, whatever the release says; a release that fails leaves the
                    // shared side held until `file` closes at the end of this closure.
                    file.unlock().ok();
                    Holding::Free
                }
                Err(TryLockError::WouldBlock) => Holding::Held,
                Err(TryLockError::Error(_unaskable)) => Holding::Unreadable,
            })
        })
        .await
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
        let (tx, rx) = tokio::sync::oneshot::channel();
        spawn_on_runtime(
            &runtime,
            Box::new(move || {
                let result = work();
                // Release the session gate before waking the caller through `tx.send`, so a follow-up operation
                // started immediately after `.await` returns cannot race with this worker's tail and observe the gate
                // still locked.
                drop(held);
                // R4 reason: the caller dropped its future, so no receiver waits for the result.
                tx.send(result).ok();
            }),
        );
        rx.await.map_err(|_join| StoreError::ShutDown { op })?
    }
}

/// Spawns a type-erased closure on `runtime`'s blocking pool so every [`DirStore::blocking`] call shares one task
/// harness.
#[inline(never)]
fn spawn_on_runtime(runtime: &Handle, work: Box<dyn FnOnce() + Send + 'static>) {
    drop(runtime.spawn_blocking(work));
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

/// Makes `path` a directory only its owner may enter (mode 0700), where the platform has such modes, and the directories
/// above it that are not there when `recursive` is set. What a person's journals sit in is theirs to read alone: the
/// journal holds every message, the files a tool read and the output of every command. A directory that is already
/// there is left as it is, its mode included: a person who made it wider meant it, and tongs does not change it.
#[cfg(unix)]
pub(crate) fn private_dir(path: &Path, recursive: bool) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(recursive)
        .mode(0o700)
        .create(path)
}

#[cfg(not(unix))]
pub(crate) fn private_dir(path: &Path, recursive: bool) -> io::Result<()> {
    if recursive {
        fs::create_dir_all(path)
    } else {
        fs::create_dir(path)
    }
}

/// Makes the new file `path`, readable and writable by its owner alone (mode 0600) where the platform has such modes,
/// and refuses a path that is already there. A file that exists is never opened by this, so its mode is left as it is.
#[cfg(unix)]
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    File::create_new(path)
}

/// Makes session `id` under `root`: the temporary directory, the journal (synced), the lock file, then the rename. The
/// root, when it is not there, is made with the directories above it as the owner's alone ([`private_dir`]), the session
/// directory is 0700 and the journal and the lock file 0600 ([`create_private`]); a root that exists keeps its mode.
fn create_session(root: &Path, id: SessionId, lines: &[u8]) -> Result<(), StoreError> {
    let at = |path: &Path| io_error(StoreOp::Create, path, id);
    private_dir(root, true).map_err(at(root))?;
    let target = root.join(id.to_string());
    if fs::symlink_metadata(&target).is_ok() {
        return Err(StoreError::Exists { session: id });
    }
    let temporary = root.join(format!("{TEMPORARY}{id}"));
    if fs::symlink_metadata(&temporary).is_ok() {
        // Only a `create` of this same id makes this name; one that crashed left it, and it holds no session.
        fs::remove_dir_all(&temporary).map_err(at(&temporary))?;
    }
    private_dir(&temporary, false).map_err(at(&temporary))?;
    let journal = temporary.join(JOURNAL);
    let mut file = create_private(&journal).map_err(at(&journal))?;
    file.write_all(lines).map_err(at(&journal))?;
    file.sync_all().map_err(at(&journal))?;
    let lock = temporary.join(LOCK);
    create_private(&lock).map_err(at(&lock))?;
    sync_dir(&temporary).map_err(at(&temporary))?;
    fs::rename(&temporary, &target).map_err(at(&target))?;
    sync_dir(root).map_err(at(root))?;
    Ok(())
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
/// file that does not name a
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

// PIN(2026-12-13): one 4 KiB OS page — coalescing ranges separated by at most one page turns scattered seeks in
// the same page neighborhood into a single contiguous read while bounding extra bytes read.
const READ_RANGES_COALESCE_GAP: u64 = 4_096;

/// Reads `ranges` from `path` in one open, coalescing contiguous or nearby spans in offset order and returning the
/// bytes in the caller's order. Returns [`StoreError::RangeOutOfBounds`] when any range reaches past the file's end.
fn read_journal_ranges(
    path: &Path,
    id: SessionId,
    ranges: &[ByteRange],
) -> Result<Vec<Vec<u8>>, StoreError> {
    if ranges.is_empty() {
        return Ok(Vec::new());
    }
    let error = || io_error(StoreOp::Read, path, id);
    let mut file = File::open(path).map_err(error())?;
    let available_u64 = file.metadata().map_err(error())?.len();
    let available = Bytes::new(available_u64);
    let mut order: Vec<(u64, u64, usize)> = ranges
        .iter()
        .enumerate()
        .map(|(idx, range)| (range.offset.get(), range.len.get(), idx))
        .collect();
    for &(offset, len, _) in &order {
        let Some(end) = offset.checked_add(len) else {
            return Err(StoreError::RangeOutOfBounds {
                session: id,
                offset: Bytes::new(offset),
                len: Bytes::new(len),
                end: Bytes::new(u64::MAX),
                available,
            });
        };
        if end > available_u64 || usize::try_from(len).is_err() {
            return Err(StoreError::RangeOutOfBounds {
                session: id,
                offset: Bytes::new(offset),
                len: Bytes::new(len),
                end: Bytes::new(end),
                available,
            });
        }
    }
    if !order.is_sorted() {
        crate::sort::by(&mut order, Ord::cmp);
    }

    let mut out = vec![Vec::new(); ranges.len()];
    let mut at = 0_usize;
    while at < order.len() {
        let Some(&(span_start, first_len, _)) = order.get(at) else {
            break;
        };
        let mut span_end = span_start.saturating_add(first_len);
        let mut next = at + 1;
        while let Some(&(cand_offset, cand_len, _)) = order.get(next) {
            if cand_offset <= span_end.saturating_add(READ_RANGES_COALESCE_GAP) {
                span_end = span_end.max(cand_offset.saturating_add(cand_len));
                next += 1;
            } else {
                break;
            }
        }
        let span_len = usize::try_from(span_end.saturating_sub(span_start)).map_err(|_over| {
            StoreError::RangeOutOfBounds {
                session: id,
                offset: Bytes::new(span_start),
                len: Bytes::new(span_end.saturating_sub(span_start)),
                end: Bytes::new(span_end),
                available,
            }
        })?;
        file.seek(SeekFrom::Start(span_start)).map_err(error())?;
        let mut buf = vec![0_u8; span_len];
        if let Err(source) = file.read_exact(&mut buf) {
            if source.kind() == io::ErrorKind::UnexpectedEof {
                let actual = file.metadata().map_or(available_u64, |meta| meta.len());
                return Err(StoreError::RangeOutOfBounds {
                    session: id,
                    offset: Bytes::new(span_start),
                    len: Bytes::new(first_len),
                    end: Bytes::new(span_end),
                    available: Bytes::new(actual),
                });
            }
            return Err(error()(source));
        }
        if next == at + 1
            && let Some(&(_, _, orig)) = order.get(at)
            && let Some(slot) = out.get_mut(orig)
        {
            *slot = buf;
        } else {
            for &(offset, len, orig) in order.get(at..next).unwrap_or_default() {
                let rel = usize::try_from(offset.saturating_sub(span_start)).unwrap_or(0);
                let len = usize::try_from(len).unwrap_or(0);
                if let (Some(slot), Some(slice)) = (out.get_mut(orig), buf.get(rel..rel + len)) {
                    *slot = slice.to_vec();
                }
            }
        }
        at = next;
    }
    Ok(out)
}

/// The first line of `source` with its newline, or all of it when it has none; reads at most one byte past
/// [`FIRST_LINE_MAX`], so a file with no line end is not held whole.
fn first_line_of(source: impl Read) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    BufReader::new(source.take(FIRST_LINE_MAX.get() + 1)).read_until(b'\n', &mut line)?;
    Ok(line)
}

/// A session's lock, let go by name when this drops, not by closing the file: a command another thread is starting keeps
/// a copy of every open descriptor from its `fork` to its `exec`, and an `flock` is on the open file description, which
/// a copy keeps open. An explicit unlock on any descriptor of the description lets the lock go at once, so a session
/// that is dropped can be opened again straight after.
struct SessionLock(File);

impl Drop for SessionLock {
    fn drop(&mut self) {
        // A lock that cannot be let go here goes with the file's last copy.
        self.0.unlock().ok();
    }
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

    fn read_ranges<'a>(
        &'a self,
        id: &'a SessionId,
        ranges: &'a [ByteRange],
    ) -> BoxFuture<'a, Result<Vec<Vec<u8>>, StoreError>> {
        if ranges.is_empty() {
            return Box::pin(std::future::ready(Ok(Vec::new())));
        }
        let (path, id, ranges) = (self.session_dir(id).join(JOURNAL), *id, ranges.to_vec());
        Box::pin(self.blocking(Some(id), StoreOp::Read, move || {
            read_journal_ranges(&path, id, &ranges)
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
                    Ok(StoreLock::new(SessionLock(file)))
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
    crate::sort::ord(&mut sessions);
    Ok(sessions)
}

impl DirStore {
    /// `engine`'s fact file: `<root>/facts/<SHA-256 of the id's JSON, hex>.json`. The id is in the file too, and a read
    /// checks it, so two ids that hashed alike would be refused, never mixed.
    fn facts_path(&self, engine: &EngineId) -> PathBuf {
        // An id of three strings always serializes.
        let id = serde_json::to_vec(engine).unwrap_or_default();
        self.root
            .join(FACTS)
            .join(format!("{}.json", digest_name(&id)))
    }
}

/// The SHA-256 of `bytes` as 64 lowercase hex digits: the name of a file that belongs to whatever the bytes name.
fn digest_name(bytes: &[u8]) -> String {
    let mut name = [0_u8; 64];
    hex::encode_into(digest(&SHA256, bytes).as_ref(), &mut name);
    String::from_utf8_lossy(&name).into_owned()
}

/// The error for work `op` on `path` of a file no session owns: a fact file or a history file.
fn facts_error(op: StoreOp, path: &Path) -> impl FnOnce(io::Error) -> StoreError + use<> {
    let path = path.to_path_buf();
    move |source| StoreError::Io { op, path, source }
}

/// The file that orders the writes of fact files against the sweep of the temporary files a dead write leaves:
/// `<root>/facts.lock`, locked and never read. It is a file and not a session directory, so `list` passes it by.
const FACTS_LOCK: &str = "facts.lock";

/// A fact write in flight: the shared lock on [`FACTS_LOCK`], held from before the write's temporary file is made
/// until the write has ended, whichever way it ended.
///
/// This is what decides which temporary file is stale, with no clock and no guess about a pid. Facts belong to an
/// engine, not to a session, so no session's lock says whether another process is writing them. Every write holds the
/// shared lock for the whole of its temporary file's life ([`create_temporary`] takes the proof of it), and the sweep
/// ([`Writing::end_and_sweep`]) deletes only after taking the exclusive lock, which it gets only when no write holds a
/// shared one: every temporary file it then finds belongs to a write that has ended, a dead process's included, since
/// the operating system releases a dead process's lock. A build older than this lock does not take it, so a sweep may
/// delete the file of its write in flight, and that write then fails by name at its rename and leaves no half file.
struct Writing(File);

impl Writing {
    /// Takes the shared lock on `root`'s facts lock file, waiting only while a sweep holds the exclusive one.
    fn begin(root: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join(FACTS_LOCK))?;
        file.lock_shared()?;
        Ok(Self(file))
    }

    /// Ends this write and, when no other write is in flight, deletes every temporary file of `facts`.
    fn end_and_sweep(self, facts: &Path) {
        // A lock that cannot be changed or taken leaves the sweep for a later write: it is housekeeping, and the
        // write it follows is already whole and synced.
        if self.0.unlock().is_ok() && self.0.try_lock().is_ok() {
            sweep(facts);
        }
    }
}

impl Drop for Writing {
    /// Lets the lock go by name, not by closing the file: a child forked in another thread holds a copy of the open
    /// file until its `exec`, and a lock left to the close would outlive this write by that long.
    fn drop(&mut self) {
        // A lock that cannot be let go here goes with the file's last copy.
        self.0.unlock().ok();
    }
}

/// Deletes the temporary files of the fact directory `facts`; the caller holds the exclusive lock, so none is a live
/// write's.
fn sweep(facts: &Path) {
    let Ok(entries) = fs::read_dir(facts) else {
        return;
    };
    // An entry or a file that cannot be read or removed is left, and the next sweep tries it again: it fails no write.
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(TEMPORARY))
        {
            fs::remove_file(entry.path()).ok();
        }
    }
}

/// Makes a new file in `dir` named `<prefix>-<n>-<name>` for the first `n`, from 0, that is not taken: the file
/// system decides (`create_new`), so two writes in one process, or two stores that share a holder, never share one.
/// The `Writing` is the proof that the sweep cannot run while this file lives.
fn create_temporary(
    _writing: &Writing,
    dir: &Path,
    prefix: &str,
    name: &str,
) -> io::Result<(PathBuf, File)> {
    for n in 0..=u32::MAX {
        let path = dir.join(format!("{prefix}-{n}-{name}"));
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Replaces the file at `path`, one of `root`'s fact files, with `bytes`: written under a temporary name in the same
/// directory, synced, renamed over it, the directory synced. The name carries `holder`'s pid and token, so a person can
/// tell whose file a leftover is, and a counter, so two writes that overlap, a process and a pid they share included,
/// write two temporary files and not one. A write that fails removes its own temporary file; one that dies leaves it
/// for the sweep a later write ends with ([`Writing`]).
fn replace_file(root: &Path, path: &Path, bytes: &[u8], holder: Holder) -> Result<(), StoreError> {
    let at = |path: &Path| facts_error(StoreOp::WriteFacts, path);
    let dir = path.parent().unwrap_or(path);
    // The fact directory may be the first thing a fresh state directory gets, so it makes the root as `create` does.
    private_dir(dir, true).map_err(at(dir))?;
    let writing = Writing::begin(root).map_err(at(&root.join(FACTS_LOCK)))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let prefix = format!("{TEMPORARY}{}-{}", holder.pid(), holder.token());
    let (temporary, mut file) = create_temporary(&writing, dir, &prefix, name).map_err(at(dir))?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(at(&temporary))
        .and_then(|()| fs::rename(&temporary, path).map_err(at(path)));
    if let Err(error) = written {
        // The error that matters is the write's own; a file that stays is a leftover the next sweep removes.
        fs::remove_file(&temporary).ok();
        return Err(error);
    }
    sync_dir(dir).map_err(at(dir))?;
    writing.end_and_sweep(dir);
    Ok(())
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
        let root = self.root.clone();
        Box::pin(self.blocking(None, StoreOp::WriteFacts, move || {
            replace_file(&root, &path, &bytes, holder)
        }))
    }
}

/// Deletes the temporary files a write that died left in `blobs`: the session's gate is held, so none is a live
/// write's. One that cannot be removed is left for the next write.
fn sweep_blob_temporaries(blobs: &Path) {
    let Ok(entries) = fs::read_dir(blobs) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(TEMPORARY))
        {
            fs::remove_file(entry.path()).ok();
        }
    }
}

/// Writes blob `hash` of session `id` under `session_dir`: nothing when an intact blob of that hash is there, else the
/// bytes under a temporary name, synced, renamed into place. A put returns only when the blob's name is durable: the
/// blob directory is synced, and so is the session's directory, which holds the blob directory's own entry. Both are
/// synced when the blob is there already too: a put that found it did not write it, and cannot know that the put that
/// did got as far as the syncs (a crash, or a sync that failed, between the rename and them).
fn put_blob_file(
    session_dir: &Path,
    id: SessionId,
    hash: BlobHash,
    bytes: &[u8],
) -> Result<Put, StoreError> {
    put_blob_synced(session_dir, id, hash, bytes, sync_dir)
}

/// [`put_blob_file`] with the directory sync it makes handed in, so that a test sees which directories are synced. The
/// sync returns [`Durable`], which only [`sync_dir`] makes: a put cannot be handed a sync that does nothing.
fn put_blob_synced(
    session_dir: &Path,
    id: SessionId,
    hash: BlobHash,
    bytes: &[u8],
    sync: impl Fn(&Path) -> io::Result<Durable>,
) -> Result<Put, StoreError> {
    let at = |path: &Path| io_error(StoreOp::PutBlob, path, id);
    let blobs = session_dir.join(BLOBS);
    // The session's own directory must be there (a session the store does not hold has no blobs to write): the blob
    // directory is made inside it and never above it, and one that is there already is left as it is.
    if let Err(source) = private_dir(&blobs, false)
        && source.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(at(&blobs)(source));
    }
    let target = blobs.join(hash.to_string());
    let durable = || {
        sync(&blobs).map_err(at(&blobs))?;
        sync(session_dir).map_err(at(session_dir))
    };
    match fs::read(&target) {
        Ok(existing) if BlobHash::of(&existing) == hash => {
            durable()?;
            return Ok(Put::Existed);
        }
        // A blob that is there and is not its name's is replaced, so the same image put again repairs it.
        Ok(_) => {}
        Err(source) if source.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(at(&target)(source)),
    }
    sweep_blob_temporaries(&blobs);
    let temporary = blobs.join(format!("{TEMPORARY}{hash}"));
    let written = create_private(&temporary)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .map_err(at(&temporary))
        .and_then(|()| fs::rename(&temporary, &target).map_err(at(&target)));
    if let Err(error) = written {
        // The write's own error is the one that matters; a file that stays is swept by the next write.
        fs::remove_file(&temporary).ok();
        return Err(error);
    }
    durable()?;
    Ok(Put::Written)
}

/// The bytes of blob `hash` under `session_dir`, checked against their name.
fn read_blob_file(
    session_dir: &Path,
    id: SessionId,
    hash: BlobHash,
) -> Result<Vec<u8>, StoreError> {
    let path = session_dir.join(BLOBS).join(hash.to_string());
    let unavailable = |why| StoreError::ImageUnavailable {
        session: id,
        sha256: hash,
        why,
    };
    match fs::read(&path) {
        Ok(bytes) if BlobHash::of(&bytes) == hash => Ok(bytes),
        Ok(_) => Err(unavailable(Unavailability::Damaged)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            Err(unavailable(Unavailability::Missing))
        }
        Err(source) => Err(StoreError::Io {
            op: StoreOp::ReadBlob,
            path,
            source,
        }),
    }
}

/// The hashes of the blobs under `session_dir`, sorted; a file whose name is not a hash is not one.
fn list_blob_files(session_dir: &Path) -> Result<Vec<BlobHash>, StoreError> {
    let blobs = session_dir.join(BLOBS);
    let error = |source| StoreError::Io {
        op: StoreOp::ListBlobs,
        path: blobs.clone(),
        source,
    };
    let entries = match fs::read_dir(&blobs) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(error(source)),
    };
    let mut hashes = Vec::new();
    for entry in entries {
        let entry = entry.map_err(error)?;
        let hash = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<BlobHash>().ok());
        if let Some(hash) = hash {
            hashes.push(hash);
        }
    }
    crate::sort::ord(&mut hashes);
    Ok(hashes)
}

impl BlobStore for DirStore {
    fn put_blob<'a>(
        &'a self,
        session: &'a SessionId,
        image: &'a CheckedImage,
    ) -> BoxFuture<'a, Result<Put, StoreError>> {
        let (dir, id, hash, bytes) = (
            self.session_dir(session),
            *session,
            image.sha256(),
            image.shared(),
        );
        Box::pin(self.blocking(Some(id), StoreOp::PutBlob, move || {
            put_blob_file(&dir, id, hash, &bytes)
        }))
    }

    fn read_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        let (dir, id) = (self.session_dir(session), *session);
        Box::pin(self.blocking(Some(id), StoreOp::ReadBlob, move || {
            read_blob_file(&dir, id, hash)
        }))
    }

    fn blobs<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<BlobHash>, StoreError>> {
        let (dir, id) = (self.session_dir(session), *session);
        Box::pin(self.blocking(Some(id), StoreOp::ListBlobs, move || list_blob_files(&dir)))
    }

    fn remove_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let (path, id) = (
            self.session_dir(session).join(BLOBS).join(hash.to_string()),
            *session,
        );
        Box::pin(self.blocking(
            Some(id),
            StoreOp::RemoveBlob,
            move || match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(source) => Err(StoreError::Io {
                    op: StoreOp::RemoveBlob,
                    path,
                    source,
                }),
            },
        ))
    }
}

/// Ensures `session_dir/snapshots/<sub_dir>` exists (failing with `NotFound` if the session directory itself does not).
fn ensure_snapshot_subdir(
    session_dir: &Path,
    id: SessionId,
    op: StoreOp,
    sub_dir: &str,
) -> Result<PathBuf, StoreError> {
    let at = |path: &Path| io_error(op, path, id);
    let snapshots = session_dir.join(SNAPSHOTS);
    if let Err(source) = private_dir(&snapshots, false)
        && source.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(at(&snapshots)(source));
    }
    let dir = snapshots.join(sub_dir);
    if let Err(source) = private_dir(&dir, false)
        && source.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(at(&dir)(source));
    }
    Ok(dir)
}

/// Syncs `dir`, the enclosing `snapshots/` folder, and `session_dir` so directory entries survive a crash.
fn sync_snapshot_dirs(
    session_dir: &Path,
    dir: &Path,
    id: SessionId,
    op: StoreOp,
) -> Result<(), StoreError> {
    let at = |path: &Path| io_error(op, path, id);
    sync_dir(dir).map_err(at(dir))?;
    let snapshots = session_dir.join(SNAPSHOTS);
    sync_dir(&snapshots).map_err(at(&snapshots))?;
    sync_dir(session_dir).map_err(at(session_dir))?;
    Ok(())
}

/// Atomically writes `bytes` to `dir/<name>` inside a session's snapshot directory (sweep stale temps, temp, sync,
/// rename, `sync_dir`).
fn write_snapshot_file_atomic(
    session_dir: &Path,
    dir: &Path,
    id: SessionId,
    op: StoreOp,
    name: &str,
    bytes: &[u8],
) -> Result<(), StoreError> {
    let at = |path: &Path| io_error(op, path, id);
    sweep_blob_temporaries(dir);
    let target = dir.join(name);
    let temporary = dir.join(format!("{TEMPORARY}{name}"));
    let written = create_private(&temporary)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .map_err(at(&temporary))
        .and_then(|()| fs::rename(&temporary, &target).map_err(at(&target)));
    if let Err(error) = written {
        fs::remove_file(&temporary).ok();
        return Err(error);
    }
    sync_snapshot_dirs(session_dir, dir, id, op)
}

fn put_snapshot_blob_file(
    session_dir: &Path,
    id: SessionId,
    digest: BlobDigest,
    bytes: &[u8],
) -> Result<Put, StoreError> {
    let blobs = ensure_snapshot_subdir(session_dir, id, StoreOp::PutSnapshotBlob, BLOBS)?;
    let name = digest.to_string();
    let target = blobs.join(&name);
    let at = |path: &Path| io_error(StoreOp::PutSnapshotBlob, path, id);
    match fs::read(&target) {
        Ok(existing) if BlobDigest::of_bytes(&existing) == digest => {
            sync_snapshot_dirs(session_dir, &blobs, id, StoreOp::PutSnapshotBlob)?;
            return Ok(Put::Existed);
        }
        Ok(_) => {}
        Err(source) if source.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(at(&target)(source)),
    }
    write_snapshot_file_atomic(
        session_dir,
        &blobs,
        id,
        StoreOp::PutSnapshotBlob,
        &name,
        bytes,
    )?;
    Ok(Put::Written)
}

fn list_snapshot_manifests(session_dir: &Path) -> Result<Vec<EntryId>, StoreError> {
    let nodes = session_dir.join(SNAPSHOTS).join(SNAPSHOT_NODES);
    let error = |source| StoreError::Io {
        op: StoreOp::ListSnapshots,
        path: nodes.clone(),
        source,
    };
    let entries = match fs::read_dir(&nodes) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(error(source)),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry.map_err(error)?;
        let id = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .and_then(|stem| stem.parse::<EntryId>().ok());
        if let Some(id) = id {
            ids.push(id);
        }
    }
    crate::sort::ord(&mut ids);
    Ok(ids)
}

impl SnapshotStore for DirStore {
    fn has_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        let (path, id) = (
            self.session_dir(session)
                .join(SNAPSHOTS)
                .join(BLOBS)
                .join(digest.to_string()),
            *session,
        );
        Box::pin(self.blocking(
            Some(id),
            StoreOp::HasSnapshotBlob,
            move || match fs::metadata(&path) {
                Ok(meta) => Ok(meta.is_file()),
                Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(source) => Err(StoreError::Io {
                    op: StoreOp::HasSnapshotBlob,
                    path,
                    source,
                }),
            },
        ))
    }

    fn put_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Put, StoreError>> {
        let (dir, id, bytes) = (self.session_dir(session), *session, bytes.to_vec());
        Box::pin(self.blocking(Some(id), StoreOp::PutSnapshotBlob, move || {
            put_snapshot_blob_file(&dir, id, digest, &bytes)
        }))
    }

    fn read_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        let (path, id) = (
            self.session_dir(session)
                .join(SNAPSHOTS)
                .join(BLOBS)
                .join(digest.to_string()),
            *session,
        );
        Box::pin(self.blocking(
            Some(id),
            StoreOp::ReadSnapshotBlob,
            move || match fs::read(&path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(source) => Err(StoreError::Io {
                    op: StoreOp::ReadSnapshotBlob,
                    path,
                    source,
                }),
            },
        ))
    }

    fn put_snapshot_manifest<'a>(
        &'a self,
        session: &'a SessionId,
        entry: EntryId,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let (dir, id, bytes) = (self.session_dir(session), *session, bytes.to_vec());
        Box::pin(
            self.blocking(Some(id), StoreOp::PutSnapshotManifest, move || {
                let nodes =
                    ensure_snapshot_subdir(&dir, id, StoreOp::PutSnapshotManifest, SNAPSHOT_NODES)?;
                write_snapshot_file_atomic(
                    &dir,
                    &nodes,
                    id,
                    StoreOp::PutSnapshotManifest,
                    &format!("{entry}.json"),
                    &bytes,
                )
            }),
        )
    }

    fn read_snapshot_manifest<'a>(
        &'a self,
        session: &'a SessionId,
        entry: EntryId,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        let (path, id) = (
            self.session_dir(session)
                .join(SNAPSHOTS)
                .join(SNAPSHOT_NODES)
                .join(format!("{entry}.json")),
            *session,
        );
        Box::pin(self.blocking(
            Some(id),
            StoreOp::ReadSnapshotManifest,
            move || match fs::read(&path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(source) => Err(StoreError::Io {
                    op: StoreOp::ReadSnapshotManifest,
                    path,
                    source,
                }),
            },
        ))
    }

    fn snapshot_entries<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<EntryId>, StoreError>> {
        let (dir, id) = (self.session_dir(session), *session);
        Box::pin(self.blocking(Some(id), StoreOp::ListSnapshots, move || {
            list_snapshot_manifests(&dir)
        }))
    }
}

#[cfg(test)]
mod tests;
