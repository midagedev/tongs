#![cfg(test)]
//! What the overhead tests count: a store that tallies the calls it is asked, over a `MemStore`. A turn's cost on a
//! long session is the store traffic it causes and the bytes it copies; this is the first, counted, not timed.

use std::sync::Mutex;

use tongs_core::BoxFuture;
use tongs_core::ids::SessionId;
use tongs_core::store::{ByteRange, Durability, MemStore, Store, StoreError, StoreLock};
use tongs_core::units::Bytes;

/// What was asked of a store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    /// Whole-journal reads: `read`, and `read_first_line`, which the default makes a read.
    pub(crate) reads: usize,
    /// Cuts of the journal.
    pub(crate) truncates: usize,
    /// `append` calls.
    pub(crate) appends: usize,
    /// Of them, those that returned only once synced.
    pub(crate) synced: usize,
}

impl Counts {
    /// What was asked since `before`.
    pub(crate) fn since(self, before: Self) -> Self {
        Self {
            reads: self.reads - before.reads,
            truncates: self.truncates - before.truncates,
            appends: self.appends - before.appends,
            synced: self.synced - before.synced,
        }
    }
}

/// The different values of `counts`, in the order they first come: what a list of identical turns prints when they
/// are not identical, in a line.
pub(crate) fn distinct(counts: &[Counts]) -> Vec<Counts> {
    let mut seen: Vec<Counts> = Vec::new();
    for count in counts {
        if !seen.contains(count) {
            seen.push(*count);
        }
    }
    seen
}

/// A `MemStore` that counts its calls.
#[derive(Default)]
pub(crate) struct Traffic {
    inner: MemStore,
    counts: Mutex<Counts>,
}

impl Traffic {
    /// What has been asked of the store so far.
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
