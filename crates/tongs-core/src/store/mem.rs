//! [`MemStore`]: journals in memory. Each operation completes in its first poll, so a dropped future has done its
//! write whole or not at all, never torn.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{Durability, Store, StoreError, StoreLock};
use crate::BoxFuture;
use crate::ids::SessionId;
use crate::units::Bytes;

/// Journals in memory, shared by every clone: a test holds one clone to read what a session wrote through another.
#[derive(Clone, Debug, Default)]
pub struct MemStore {
    /// Each session's journal and whether its lock is held; shared by clones, so a mutex (R9: a shared handle).
    sessions: Arc<Mutex<BTreeMap<SessionId, MemJournal>>>,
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
                    return Err(StoreError::Locked { session: *id });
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
