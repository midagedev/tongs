//! [`MemStore`]: journals in memory. Each operation completes in its first poll, so a dropped future has done its
//! write whole or not at all, never torn.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{Durability, FactStore, Store, StoreError, StoreLock, first_line_within_bound};
use crate::BoxFuture;
use crate::engine::EngineId;
use crate::facts::EngineFacts;
use crate::ids::SessionId;
use crate::units::Bytes;

/// Journals in memory, shared by every clone: a test holds one clone to read what a session wrote through another.
#[derive(Clone, Debug, Default)]
pub struct MemStore {
    /// Each session's journal and whether its lock is held; shared by clones, so a mutex (R9: a shared handle).
    sessions: Arc<Mutex<BTreeMap<SessionId, MemJournal>>>,
    /// Each engine's fact file, as written: the bytes `DirStore` would hold, so a read checks them as it does.
    facts: Arc<Mutex<BTreeMap<EngineId, Vec<u8>>>>,
}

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
