//! The store seat (design §3.5, §4.1): where journals live. The journal asks it for six things (create, read, append,
//! truncate, lock, list) and nothing else, so a host can keep sessions anywhere.
//!
//! Two stores ship: [`DirStore`], one directory a session under a root the host gives (`journal.jsonl` and `lock`),
//! and [`MemStore`], in memory, for tests and hosts that keep nothing.
//!
//! Both also keep engines' facts ([`FactStore`], design §4.2, M1): one fact file per [`EngineId`], shared by every
//! session and by `tongs probe`. `DirStore` keeps them under the root's `facts` directory, which no session id names.
//!
//! # Writes and drops
//!
//! Each method's future, dropped before it completes, may have done its write whole, torn (a crash mid-write) or not
//! at all; the journal's repair handles each (design §3.3). Both stores add one ordering rule: a dropped write never
//! lands after an operation on the same session that started after the drop, so a repair that reads the journal reads
//! every byte a dropped write will ever add.

mod dir;
mod mem;

use std::fmt;
use std::io;
use std::path::PathBuf;

pub use dir::DirStore;
pub use mem::MemStore;

use crate::BoxFuture;
use crate::engine::EngineId;
use crate::facts::{EngineFacts, FactFileError};
use crate::ids::SessionId;
use crate::units::Bytes;

/// How far an append must get before it returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Durability {
    /// Handed to the operating system; durable at the next sync.
    Written,
    /// On the disk: the append's bytes and every earlier one survive a crash.
    Synced,
}

/// A session's lock, held until this guard drops (design §3.5: an advisory lock held while the session is open).
pub struct StoreLock {
    /// Whatever releases the lock when dropped: a lock file's handle, a set entry.
    _held: Box<dyn Send + Sync>,
}

impl StoreLock {
    /// A guard whose `held` value releases the lock in its `Drop`. For a store a host writes.
    #[must_use]
    pub fn new(held: impl Send + Sync + 'static) -> Self {
        Self {
            _held: Box::new(held),
        }
    }
}

impl fmt::Debug for StoreLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StoreLock")
    }
}

/// What a store was doing when it failed, for the error's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoreOp {
    /// Making a session.
    Create,
    /// Reading a journal.
    Read,
    /// Appending to a journal.
    Append,
    /// Cutting a journal's torn end.
    Truncate,
    /// Taking a session's lock.
    Lock,
    /// Listing sessions.
    List,
    /// Reading an engine's fact file.
    ReadFacts,
    /// Writing an engine's fact file.
    WriteFacts,
}

impl fmt::Display for StoreOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Create => "create",
            Self::Read => "read",
            Self::Append => "append to",
            Self::Truncate => "truncate",
            Self::Lock => "lock",
            Self::List => "list",
            Self::ReadFacts => "read the fact file",
            Self::WriteFacts => "write the fact file",
        })
    }
}

/// Why a store could not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// No session with this id.
    #[error("not_found: no session {session} in the store — list the store's sessions for the id")]
    NotFound {
        /// The session asked for.
        session: SessionId,
    },
    /// A session with this id exists already.
    #[error("exists: session {session} is already in the store — make the session with a new id")]
    Exists {
        /// The session asked for.
        session: SessionId,
    },
    /// Another client holds the session's lock.
    #[error(
        "locked: session {session} is open in another client — close it there (`tongs sessions show` reads it)"
    )]
    Locked {
        /// The session asked for.
        session: SessionId,
    },
    /// This process holds the session's lock: the handle that held it is gone or is another in this process, and a
    /// command this process was starting (a child between its `fork` and its `exec`) may still have a copy of the
    /// lock's descriptor, which keeps the lock for that instant.
    #[error(
        "held_here: session {session} is still held by this process — a command it is starting may keep the lock for an instant; try again, or close the other handle of it"
    )]
    HeldHere {
        /// The session asked for.
        session: SessionId,
    },
    /// A truncation asked to grow a journal or cut below its length.
    #[error(
        "bad_length: cannot cut session {session} to {to}; its journal is {len} — re-read the journal and retry"
    )]
    BadLength {
        /// The session.
        session: SessionId,
        /// The length asked for.
        to: Bytes,
        /// The journal's length.
        len: Bytes,
    },
    /// The operating system refused a file operation.
    #[error("io: cannot {op} {}: {source} — check the path's permissions and the disk's free space", path.display())]
    Io {
        /// What the store was doing.
        op: StoreOp,
        /// The file or directory.
        path: PathBuf,
        /// The operating system's error.
        #[source]
        source: io::Error,
    },
    /// An engine's fact file does not read as that engine's facts; nothing reads it as defaults.
    #[error(
        "bad_facts: the fact file at {place} does not read ({why}) — probe the engine again, or delete the file"
    )]
    BadFacts {
        /// The file (or `memory`).
        place: String,
        /// Why.
        #[source]
        why: FactFileError,
    },
    /// File work runs on tokio's blocking pool, and the future was polled outside a tokio runtime.
    #[error(
        "no_runtime: DirStore was called outside a tokio runtime — call it from a task on tokio"
    )]
    NoRuntime,
    /// The blocking task did not finish: the runtime is shutting down.
    #[error(
        "shut_down: the {op} did not finish because the runtime is shutting down — reopen the session"
    )]
    ShutDown {
        /// What the store was doing.
        op: StoreOp,
    },
}

/// Where journals live (design §4.1). Every method is keyed by the session id; a host's own store implements this.
///
/// # Cancel safety
///
/// Every method returns a future. Dropped, a method has done its write whole, torn or not at all, and a write never
/// lands after a later operation on the same session started (the module's "Writes and drops"). Reads and `list`
/// change nothing.
pub trait Store: Send + Sync {
    /// Makes session `id` with `lines` as its journal: written under a temporary name, synced, renamed into place.
    ///
    /// # Errors
    ///
    /// [`StoreError::Exists`] when the session exists; [`StoreError::Io`] when the disk refuses.
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// The whole journal of session `id`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`]; [`StoreError::Io`].
    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>>;

    /// The first line of session `id`'s journal, with its newline: the header, which is the only line that records the
    /// folder the session was started in. A journal with no newline yet holds a torn first line, and what there is of
    /// it is returned. A store that can read a part of a journal reads no further than the line; this default reads the
    /// whole journal and cuts it, so a host's own store need not provide it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`]; [`StoreError::Io`].
    fn read_first_line<'a>(
        &'a self,
        id: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            let mut bytes = self.read(id).await?;
            bytes.truncate(first_line_len(&bytes));
            Ok(bytes)
        })
    }

    /// Adds `lines` at the end of session `id`'s journal, returning once they are as durable as `durability` says.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`]; [`StoreError::Io`].
    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Cuts session `id`'s journal to `len` bytes and syncs: the one write that is not an append, used only to cut a
    /// torn last line (design §3.3).
    ///
    /// # Errors
    ///
    /// [`StoreError::BadLength`] when `len` is longer than the journal; [`StoreError::NotFound`];
    /// [`StoreError::Io`].
    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Takes session `id`'s lock, held until the returned guard drops.
    ///
    /// # Errors
    ///
    /// [`StoreError::Locked`] when another holder has it; [`StoreError::HeldHere`] when the holder is this process
    /// (a store that cannot tell holders apart answers `Locked`); [`StoreError::NotFound`]; [`StoreError::Io`].
    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>>;

    /// Every session in the store, in id order (which is the order they were made in, to the millisecond).
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`].
    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>>;
}

/// The length of the first line of `bytes`, its newline included; all of `bytes` when it has no newline.
fn first_line_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(bytes.len(), |at| at + 1)
}

/// Where engines' facts live (design §4.2, M1): one fact file per [`EngineId`] ([`EngineFacts::to_file`]). A sibling of
/// [`Store`], so a host's own journal store need not keep facts.
///
/// # Cancel safety
///
/// Dropped, a write has replaced the file whole or not at all (written under a temporary name, synced, renamed). A read
/// changes nothing.
pub trait FactStore: Send + Sync {
    /// `engine`'s facts, or `None` when none were written.
    ///
    /// # Errors
    ///
    /// [`StoreError::BadFacts`] for a file that does not read as `engine`'s facts; [`StoreError::Io`].
    fn read_facts<'a>(
        &'a self,
        engine: &'a EngineId,
    ) -> BoxFuture<'a, Result<Option<EngineFacts>, StoreError>>;

    /// Replaces `engine`'s facts with `facts`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`].
    fn write_facts<'a>(
        &'a self,
        engine: &'a EngineId,
        facts: &'a EngineFacts,
    ) -> BoxFuture<'a, Result<(), StoreError>>;
}
