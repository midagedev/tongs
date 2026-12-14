//! [`MemStore`]: journals in memory. Each operation completes in its first poll, so a dropped future has done its
//! write whole or not at all, never torn.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{
    BlobStore, ByteRange, Durability, FactStore, Put, SnapshotStore, Store, StoreError, StoreLock,
    first_line_within_bound, slice_ranges,
};
use crate::BoxFuture;
use crate::engine::EngineId;
use crate::facts::EngineFacts;
use crate::ids::{EntryId, SessionId};
use crate::image::{BlobHash, CheckedImage, Unavailability};
use crate::snapshot::BlobDigest;
use crate::units::Bytes;

/// Journals in memory, shared by every clone: a test holds one clone to read what a session wrote through another.
#[derive(Clone, Debug, Default)]
pub struct MemStore {
    /// Each session's journal and whether its lock is held; shared by clones, so a mutex (R9: a shared handle).
    sessions: Arc<Mutex<BTreeMap<SessionId, MemJournal>>>,
    /// Each engine's fact file, as written: the bytes `DirStore` would hold, so a read checks them as it does.
    facts: Arc<Mutex<BTreeMap<EngineId, Vec<u8>>>>,
    /// Each session's blobs by hash, as written: the bytes `DirStore` would hold in its files, so a read checks them as
    /// it does.
    blobs: Arc<Mutex<BlobMap>>,
    /// Each session's working-tree snapshot blobs by digest.
    snapshot_blobs: Arc<Mutex<SnapshotBlobMap>>,
    /// Each session's working-tree snapshot manifests by entry id.
    snapshot_manifests: Arc<Mutex<SnapshotManifestMap>>,
}

/// Blobs as written, by session and hash.
type BlobMap = BTreeMap<(SessionId, BlobHash), Vec<u8>>;
/// Snapshot blobs as written, by session and digest.
type SnapshotBlobMap = BTreeMap<(SessionId, BlobDigest), Vec<u8>>;
/// Snapshot manifests as written, by session and entry id.
type SnapshotManifestMap = BTreeMap<(SessionId, EntryId), Vec<u8>>;

/// One session in memory.
#[derive(Debug, Default)]
struct MemJournal {
    /// The journal's bytes.
    bytes: Vec<u8>,
    /// Whether a [`StoreLock`] for it is alive.
    locked: bool,
}

impl MemStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The sessions, recovering the map if a panicking test poisoned it (nothing here panics).
    fn sessions(&self) -> MutexGuard<'_, BTreeMap<SessionId, MemJournal>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `op` on session `id`'s journal, or fails with `NotFound`.
    fn with<T>(
        &self,
        id: &SessionId,
        op: impl FnOnce(&mut MemJournal) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut sessions = self.sessions();
        let journal = sessions
            .get_mut(id)
            .ok_or(StoreError::NotFound { session: *id })?;
        op(journal)
    }
}

/// Releases a [`MemStore`] session's lock when dropped.
struct MemLock {
    /// The store's sessions.
    sessions: Arc<Mutex<BTreeMap<SessionId, MemJournal>>>,
    /// The locked session.
    id: SessionId,
}

impl Drop for MemLock {
    fn drop(&mut self) {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(journal) = sessions.get_mut(&self.id) {
            journal.locked = false;
        }
    }
}

impl Store for MemStore {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let mut sessions = self.sessions();
            if sessions.contains_key(id) {
                return Err(StoreError::Exists { session: *id });
            }
            sessions.insert(
                *id,
                MemJournal {
                    bytes: lines.to_vec(),
                    locked: false,
                },
            );
            Ok(())
        })
    }

    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move { self.with(id, |journal| Ok(journal.bytes.clone())) })
    }

    fn read_first_line<'a>(
        &'a self,
        id: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            self.with(id, |journal| {
                let end = super::first_line_len(&journal.bytes);
                let line = journal.bytes.get(..end).unwrap_or_default().to_vec();
                first_line_within_bound(*id, line)
            })
        })
    }

    fn read_ranges<'a>(
        &'a self,
        id: &'a SessionId,
        ranges: &'a [ByteRange],
    ) -> BoxFuture<'a, Result<Vec<Vec<u8>>, StoreError>> {
        Box::pin(async move {
            if ranges.is_empty() {
                return Ok(Vec::new());
            }
            self.with(id, |journal| slice_ranges(*id, &journal.bytes, ranges))
        })
    }

    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        _durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            self.with(id, |journal| {
                journal.bytes.extend_from_slice(lines);
                Ok(())
            })
        })
    }

    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            self.with(id, |journal| {
                let current = Bytes::of_len(journal.bytes.len());
                let keep = usize::try_from(len.get())
                    .ok()
                    .filter(|_| len <= current)
                    .ok_or(StoreError::BadLength {
                        session: *id,
                        to: len,
                        len: current,
                    })?;
                journal.bytes.truncate(keep);
                Ok(())
            })
        })
    }

    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        Box::pin(async move {
            self.with(id, |journal| {
                if journal.locked {
                    // Every handle of a `MemStore` is one process's, so there is no other holder to name or to tell
                    // from this one: a second take is `Locked`, with no pid.
                    return Err(StoreError::Locked {
                        session: *id,
                        holder: None,
                    });
                }
                journal.locked = true;
                Ok(())
            })?;
            Ok(StoreLock::new(MemLock {
                sessions: Arc::clone(&self.sessions),
                id: *id,
            }))
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        Box::pin(async move { Ok(self.sessions().keys().copied().collect()) })
    }
}

impl MemStore {
    /// Writes `bytes` as `engine`'s fact file, as they are: a host's or a test's own file, read as `DirStore` reads one.
    pub fn plant_facts(&self, engine: &EngineId, bytes: &[u8]) {
        self.facts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(engine.clone(), bytes.to_vec());
    }
}

impl FactStore for MemStore {
    fn read_facts<'a>(
        &'a self,
        engine: &'a EngineId,
    ) -> BoxFuture<'a, Result<Option<EngineFacts>, StoreError>> {
        let bytes = self
            .facts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(engine)
            .cloned();
        Box::pin(std::future::ready(bytes.map_or(Ok(None), |bytes| {
            EngineFacts::from_file(&bytes, engine)
                .map(Some)
                .map_err(|why| StoreError::BadFacts {
                    place: "memory".to_owned(),
                    why,
                })
        })))
    }

    fn write_facts<'a>(
        &'a self,
        engine: &'a EngineId,
        facts: &'a EngineFacts,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.plant_facts(engine, &facts.to_file(engine));
        Box::pin(std::future::ready(Ok(())))
    }
}

impl MemStore {
    /// The blobs, recovering the map if a panicking test poisoned it (nothing here panics).
    fn blob_map(&self) -> MutexGuard<'_, BlobMap> {
        self.blobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes `bytes` as session `session`'s blob `hash`, as they are and whether or not they hash to it: a test's
    /// own damaged or foreign blob, read as `DirStore` reads one.
    pub fn plant_blob(&self, session: SessionId, hash: BlobHash, bytes: &[u8]) {
        self.blob_map().insert((session, hash), bytes.to_vec());
    }
}

impl BlobStore for MemStore {
    fn put_blob<'a>(
        &'a self,
        session: &'a SessionId,
        image: &'a CheckedImage,
    ) -> BoxFuture<'a, Result<Put, StoreError>> {
        Box::pin(async move {
            if !self.sessions().contains_key(session) {
                return Err(StoreError::NotFound { session: *session });
            }
            let hash = image.sha256();
            let mut blobs = self.blob_map();
            if blobs
                .get(&(*session, hash))
                .is_some_and(|held| BlobHash::of(held) == hash)
            {
                return Ok(Put::Existed);
            }
            blobs.insert((*session, hash), image.bytes().to_vec());
            Ok(Put::Written)
        })
    }

    fn read_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            let unavailable = |why| StoreError::ImageUnavailable {
                session: *session,
                sha256: hash,
                why,
            };
            match self.blob_map().get(&(*session, hash)) {
                None => Err(unavailable(Unavailability::Missing)),
                Some(held) if BlobHash::of(held) != hash => {
                    Err(unavailable(Unavailability::Damaged))
                }
                Some(held) => Ok(held.clone()),
            }
        })
    }

    fn blobs<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<BlobHash>, StoreError>> {
        Box::pin(async move {
            Ok(self
                .blob_map()
                .keys()
                .filter(|(owner, _)| owner == session)
                .map(|(_, hash)| *hash)
                .collect())
        })
    }

    fn remove_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            self.blob_map().remove(&(*session, hash));
            Ok(())
        })
    }
}

impl MemStore {
    fn snapshot_blob_map(&self) -> MutexGuard<'_, SnapshotBlobMap> {
        self.snapshot_blobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn snapshot_manifest_map(&self) -> MutexGuard<'_, SnapshotManifestMap> {
        self.snapshot_manifests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes `bytes` as session `session`'s snapshot blob `digest` verbatim (for testing corrupt/tampered blobs).
    pub fn plant_snapshot_blob(&self, session: SessionId, digest: BlobDigest, bytes: &[u8]) {
        self.snapshot_blob_map()
            .insert((session, digest), bytes.to_vec());
    }

    /// Removes session `session`'s snapshot blob `digest` (for testing missing blobs).
    pub fn remove_snapshot_blob(&self, session: SessionId, digest: BlobDigest) {
        self.snapshot_blob_map().remove(&(session, digest));
    }

    /// Writes `bytes` as session `session`'s snapshot manifest for `entry` verbatim (for testing corrupt manifests).
    pub fn plant_snapshot_manifest(&self, session: SessionId, entry: EntryId, bytes: &[u8]) {
        self.snapshot_manifest_map()
            .insert((session, entry), bytes.to_vec());
    }
}

impl SnapshotStore for MemStore {
    fn has_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async move { Ok(self.snapshot_blob_map().contains_key(&(*session, digest))) })
    }

    fn put_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Put, StoreError>> {
        Box::pin(async move {
            if !self.sessions().contains_key(session) {
                return Err(StoreError::NotFound { session: *session });
            }
            let mut map = self.snapshot_blob_map();
            if map
                .get(&(*session, digest))
                .is_some_and(|held| BlobDigest::of_bytes(held) == digest)
            {
                return Ok(Put::Existed);
            }
            map.insert((*session, digest), bytes.to_vec());
            Ok(Put::Written)
        })
    }

    fn read_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(async move { Ok(self.snapshot_blob_map().get(&(*session, digest)).cloned()) })
    }

    fn put_snapshot_manifest<'a>(
        &'a self,
        session: &'a SessionId,
        entry: EntryId,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            if !self.sessions().contains_key(session) {
                return Err(StoreError::NotFound { session: *session });
            }
            self.snapshot_manifest_map()
                .insert((*session, entry), bytes.to_vec());
            Ok(())
        })
    }

    fn read_snapshot_manifest<'a>(
        &'a self,
        session: &'a SessionId,
        entry: EntryId,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(async move {
            Ok(self
                .snapshot_manifest_map()
                .get(&(*session, entry))
                .cloned())
        })
    }

    fn snapshot_entries<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<EntryId>, StoreError>> {
        Box::pin(async move {
            Ok(self
                .snapshot_manifest_map()
                .keys()
                .filter(|(owner, _)| owner == session)
                .map(|(_, entry)| *entry)
                .collect())
        })
    }
}
