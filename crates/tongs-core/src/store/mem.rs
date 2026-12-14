use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{
    BlobStore, ByteRange, Durability, FactStore, Put, Store, StoreError, StoreLock,
    first_line_within_bound, slice_ranges,
};
use crate::BoxFuture;
use crate::engine::EngineId;
use crate::facts::EngineFacts;
use crate::ids::SessionId;
use crate::image::{BlobHash, CheckedImage, Unavailability};
use crate::units::Bytes;

#[derive(Clone, Debug, Default)]
pub struct MemStore {
    sessions: Arc<Mutex<BTreeMap<SessionId, MemJournal>>>,
    facts: Arc<Mutex<BTreeMap<EngineId, Vec<u8>>>>,
    blobs: Arc<Mutex<BlobMap>>,
}

type BlobMap = BTreeMap<(SessionId, BlobHash), Vec<u8>>;

#[derive(Debug, Default)]
struct MemJournal {
    bytes: Vec<u8>,
    locked: bool,
}

impl MemStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn sessions(&self) -> MutexGuard<'_, BTreeMap<SessionId, MemJournal>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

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

struct MemLock {
    sessions: Arc<Mutex<BTreeMap<SessionId, MemJournal>>>,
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
    fn blob_map(&self) -> MutexGuard<'_, BlobMap> {
        self.blobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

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
