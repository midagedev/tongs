pub(crate) mod durable;
pub(crate) mod history;

pub use history::{Appended, ENTRY_MAX, FILE_MAX, HistoryKey, Recalled};
use std::any::Any;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use tokio::sync::Mutex as Gate;

use ring::digest::{SHA256, digest};

use super::{
    BlobStore, ByteRange, Durability, FIRST_LINE_MAX, FactStore, Holder, Holding, Put, Store,
    StoreError, StoreLock, StoreOp, first_line_within_bound,
};
use crate::BoxFuture;
use crate::engine::EngineId;
use crate::facts::EngineFacts;
use crate::hex;
use crate::ids::SessionId;
use crate::image::{BlobHash, CheckedImage, Unavailability};
use crate::units::Bytes;
use durable::{Durable, let_go, sync_dir};

const JOURNAL: &str = "journal.jsonl";
const LOCK: &str = "lock";
const LOGS: &str = "logs";
const TEMPORARY: &str = ".tmp-";
const FACTS: &str = "facts";
const BLOBS: &str = "blobs";

#[derive(Debug)]
pub struct DirStore {
    root: PathBuf,
    holder: Holder,
    gates: Mutex<BTreeMap<SessionId, Arc<Gate<()>>>>,
}

impl DirStore {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, holder: Holder) -> Self {
        Self {
            root: root.into(),
            holder,
            gates: Mutex::new(BTreeMap::new()),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    // WHY: the answer is of the instant it was asked: ask before reading the journal, so a call the journal shows started
    // and not answered is read against a lock that was held (or free) no later than the read.
    pub async fn holding(&self, id: &SessionId) -> Result<Holding, StoreError> {
        let path = self.session_dir(id).join(LOCK);
        self.blocking(Some(*id), StoreOp::Lock, move || {
            // WHY: a lock file that cannot be opened or asked names nobody; the reason is the variant, and the cause
            // would change nothing a viewer can do.
            let Ok(file) = OpenOptions::new().read(true).open(&path) else {
                return Ok(Holding::Unreadable);
            };
            Ok(match file.try_lock_shared() {
                Ok(()) => {
                    // WHY: the lock was free when asked, whatever the release says; a release that fails leaves the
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

    fn session_dir(&self, id: &SessionId) -> PathBuf {
        self.root.join(id.to_string())
    }

    fn gate(&self, id: &SessionId) -> Arc<Gate<()>> {
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(gates.entry(*id).or_default())
    }

    async fn blocking<T: Send + 'static>(
        &self,
        id: Option<SessionId>,
        op: StoreOp,
        work: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let erased = self
            .blocking_erased(
                id,
                op,
                Box::new(move || work().map(|value| Box::new(value) as Box<dyn Any + Send>)),
            )
            .await?;
        // WHY: the box holds the `T` the closure above made; a different type cannot reach here.
        erased
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_other| StoreError::ShutDown { op })
    }

    // WHY: one task body for every store operation, so the gate, the channel and the wait are not compiled once per
    // result type (docs/size.md).
    async fn blocking_erased(
        &self,
        id: Option<SessionId>,
        op: StoreOp,
        work: ErasedWork,
    ) -> Result<Box<dyn Any + Send>, StoreError> {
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
                drop(held);
                // WHY: the caller dropped its future, so no receiver waits for the result.
                tx.send(result).ok();
            }),
        );
        rx.await.map_err(|_join| StoreError::ShutDown { op })?
    }
}

type ErasedWork = Box<dyn FnOnce() -> Result<Box<dyn Any + Send>, StoreError> + Send + 'static>;

#[inline(never)]
fn spawn_on_runtime(runtime: &Handle, work: Box<dyn FnOnce() + Send + 'static>) {
    drop(runtime.spawn_blocking(work));
}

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

fn create_session(root: &Path, id: SessionId, lines: &[u8]) -> Result<(), StoreError> {
    let at = |path: &Path| io_error(StoreOp::Create, path, id);
    private_dir(root, true).map_err(at(root))?;
    let target = root.join(id.to_string());
    if fs::symlink_metadata(&target).is_ok() {
        return Err(StoreError::Exists { session: id });
    }
    let temporary = root.join(format!("{TEMPORARY}{id}"));
    if fs::symlink_metadata(&temporary).is_ok() {
        // WHY: only a `create` of this same id makes this name; one that crashed left it, and it holds no session.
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

fn record_holder(file: &mut File, holder: Holder) -> io::Result<()> {
    file.set_len(0)?;
    file.write_all(holder.record().as_bytes())
}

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

fn first_line_of(source: impl Read) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    BufReader::new(source.take(FIRST_LINE_MAX.get() + 1)).read_until(b'\n', &mut line)?;
    Ok(line)
}

struct SessionLock(File);

impl Drop for SessionLock {
    fn drop(&mut self) {
        let_go(&self.0);
    }
}

impl Store for DirStore {
    fn logs(&self, id: &SessionId) -> Option<PathBuf> {
        Some(self.session_dir(id).join(LOGS))
    }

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
    fn facts_path(&self, engine: &EngineId) -> PathBuf {
        // WHY: an id of three strings always serializes.
        let id = serde_json::to_vec(engine).unwrap_or_default();
        self.root
            .join(FACTS)
            .join(format!("{}.json", digest_name(&id)))
    }
}

fn digest_name(bytes: &[u8]) -> String {
    let mut name = [0_u8; 64];
    hex::encode_into(digest(&SHA256, bytes).as_ref(), &mut name);
    String::from_utf8_lossy(&name).into_owned()
}

fn facts_error(op: StoreOp, path: &Path) -> impl FnOnce(io::Error) -> StoreError + use<> {
    let path = path.to_path_buf();
    move |source| StoreError::Io { op, path, source }
}

const FACTS_LOCK: &str = "facts.lock";

struct Writing(File);

impl Writing {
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

    fn end_and_sweep(self, facts: &Path) {
        // WHY: a lock that cannot be changed or taken leaves the sweep for a later write: it is housekeeping, and the write
        // it follows is already whole and synced.
        if self.0.unlock().is_ok() && self.0.try_lock().is_ok() {
            sweep(facts);
        }
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        let_go(&self.0);
    }
}

fn sweep(facts: &Path) {
    let Ok(entries) = fs::read_dir(facts) else {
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

fn replace_file(root: &Path, path: &Path, bytes: &[u8], holder: Holder) -> Result<(), StoreError> {
    let at = |path: &Path| facts_error(StoreOp::WriteFacts, path);
    let dir = path.parent().unwrap_or(path);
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
        // WHY: the error that matters is the write's own; a file that stays is a leftover the next sweep removes.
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

fn put_blob_file(
    session_dir: &Path,
    id: SessionId,
    hash: BlobHash,
    bytes: &[u8],
) -> Result<Put, StoreError> {
    put_blob_synced(session_dir, id, hash, bytes, sync_dir)
}

fn put_blob_synced(
    session_dir: &Path,
    id: SessionId,
    hash: BlobHash,
    bytes: &[u8],
    sync: impl Fn(&Path) -> io::Result<Durable>,
) -> Result<Put, StoreError> {
    let at = |path: &Path| io_error(StoreOp::PutBlob, path, id);
    let blobs = session_dir.join(BLOBS);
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
        // WHY: the write's own error is the one that matters; a file that stays is swept by the next write.
        fs::remove_file(&temporary).ok();
        return Err(error);
    }
    durable()?;
    Ok(Put::Written)
}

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

#[cfg(test)]
mod tests;
