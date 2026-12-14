#![cfg(test)]

use std::sync::Mutex;

use tongs_core::BoxFuture;
use tongs_core::ids::SessionId;
use tongs_core::store::{ByteRange, Durability, MemStore, Store, StoreError, StoreLock};
use tongs_core::units::Bytes;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) reads: usize,
    pub(crate) truncates: usize,
    pub(crate) appends: usize,
    pub(crate) synced: usize,
}

impl Counts {
    pub(crate) fn since(self, before: Self) -> Self {
        Self {
            reads: self.reads - before.reads,
            truncates: self.truncates - before.truncates,
            appends: self.appends - before.appends,
            synced: self.synced - before.synced,
        }
    }
}

pub(crate) fn distinct(counts: &[Counts]) -> Vec<Counts> {
    let mut seen: Vec<Counts> = Vec::new();
    for count in counts {
        if !seen.contains(count) {
            seen.push(*count);
        }
    }
    seen
}

#[derive(Default)]
pub(crate) struct Traffic {
    inner: MemStore,
    counts: Mutex<Counts>,
}

impl Traffic {
    pub(crate) fn counts(&self) -> Counts {
        *self.counts.lock().unwrap()
    }

    fn count(&self, tally: impl FnOnce(&mut Counts)) {
        tally(&mut self.counts.lock().unwrap());
    }
}

impl Store for Traffic {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.create(id, lines)
    }

    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        self.count(|counts| counts.reads += 1);
        self.inner.read(id)
    }

    fn read_ranges<'a>(
        &'a self,
        id: &'a SessionId,
        ranges: &'a [ByteRange],
    ) -> BoxFuture<'a, Result<Vec<Vec<u8>>, StoreError>> {
        self.inner.read_ranges(id, ranges)
    }

    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.count(|counts| {
            counts.appends += 1;
            counts.synced += usize::from(durability == Durability::Synced);
        });
        self.inner.append(id, lines, durability)
    }

    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.count(|counts| counts.truncates += 1);
        self.inner.truncate(id, len)
    }

    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        self.inner.lock(id)
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        self.inner.list()
    }
}
