//! The store seat (design §3.5, §4.1): where journals live. The journal asks it for six things (create, read, append,
//! truncate, lock, list) and nothing else, so a host can keep sessions anywhere.
//!
//! Two stores ship: [`DirStore`], one directory a session under a root the host gives (`journal.jsonl` and `lock`),
//! and [`MemStore`], in memory, for tests and hosts that keep nothing.
//!
//! A process names itself to `DirStore` by a [`Holder`] (a pid and a random token, made once at the top of its `main`),
//! and a lock file holds that name, so a refused lock says whether the holder is this process (design §3.5).
//!
//! Both also keep engines' facts ([`FactStore`], design §4.2, M1): one fact file per [`EngineId`], shared by every
//! session. Only `tongs doctor --save` writes one today. `DirStore` keeps them under the
//! root's `facts` directory, which no session id names.
//!
//! And both keep the images of a session's entries ([`BlobStore`], the vision design §b): one blob file per image,
//! named by the SHA-256 of its bytes, in the session's own `blobs` directory. A host that keeps no blobs implements
//! only [`Store`], and its sessions hold no images.
//!
//! # Writes and drops
//!
//! Each method's future, dropped before it completes, may have done its write whole, torn (a crash mid-write) or not
//! at all; the journal's repair handles each (design §3.3). Both stores add one ordering rule: a dropped write never
//! lands after an operation on the same session that started after the drop, so a repair that reads the journal reads
//! every byte a dropped write will ever add.

pub(crate) mod dir;
mod holder;
mod mem;

use std::fmt;
use std::io;
use std::path::PathBuf;

pub use dir::{Appended, DirStore, ENTRY_MAX, FILE_MAX, HistoryKey, Recalled};
pub use holder::{Holder, HolderToken};
pub use mem::MemStore;

use crate::BoxFuture;
use crate::engine::EngineId;
use crate::facts::{EngineFacts, FactFileError};
use crate::ids::{EntryId, SessionId};
use crate::image::{BlobHash, CheckedImage, Unavailability};
use crate::snapshot::BlobDigest;
use crate::units::Bytes;

/// The most bytes of a journal's first line, its newline included, that a store reads: the header's bound.
// PIN(2026-12-11): design value, 16 MiB; the format bounds no header (the system text and the tool specs are the
// host's),
// so this is a choice, not a derivation. It is the bound the MCP reader puts on one message of a tool server
// (`MAX_MESSAGE`), the largest single line tongs reads from anywhere else; one server's tool listing, at most 256 tools
// of 8 KiB of description and 32 KiB of schema (`mcp/listing.rs`) is 10 MiB as sent, so a header holding one fits. The
// CLI's own system text, the project file, is at most 32 KiB (`app/project.rs`, 192 KiB with every byte escaped). A
// first line past it is not a header tongs wrote, and a read of one stops here instead of holding what it finds.
pub const FIRST_LINE_MAX: Bytes = Bytes::new(16 * 1024 * 1024);

/// One byte range inside a session's journal: `offset` bytes from the start, `len` bytes long.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteRange {
    /// Byte offset from the start of the journal.
    pub offset: Bytes,
    /// Byte length of the range (including the line's trailing newline).
    pub len: Bytes,
}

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
    /// Reading a project's prompt history.
    ReadHistory,
    /// Appending to a project's prompt history.
    AppendHistory,
    /// Writing an image's blob file.
    PutBlob,
    /// Reading an image's blob file.
    ReadBlob,
    /// Listing a session's blob files.
    ListBlobs,
    /// Removing an image's blob file.
    RemoveBlob,
    /// Checking whether a snapshot blob exists.
    HasSnapshotBlob,
    /// Writing a snapshot blob file.
    PutSnapshotBlob,
    /// Reading a snapshot blob file.
    ReadSnapshotBlob,
    /// Writing a snapshot manifest file.
    PutSnapshotManifest,
    /// Reading a snapshot manifest file.
    ReadSnapshotManifest,
    /// Listing a session's snapshot manifests.
    ListSnapshots,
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
            Self::ReadHistory => "read the prompt history",
            Self::AppendHistory => "append to the prompt history",
            Self::PutBlob => "write the blob file in",
            Self::ReadBlob => "read the blob file in",
            Self::ListBlobs => "list the blob files in",
            Self::RemoveBlob => "remove the blob file in",
            Self::HasSnapshotBlob => "check the snapshot blob in",
            Self::PutSnapshotBlob => "write the snapshot blob in",
            Self::ReadSnapshotBlob => "read the snapshot blob in",
            Self::PutSnapshotManifest => "write the snapshot manifest in",
            Self::ReadSnapshotManifest => "read the snapshot manifest in",
            Self::ListSnapshots => "list the snapshots in",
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
        "locked: session {session} is open in another client{} — close it there, or go on in another session (`tongs sessions` lists them)",
        by(*.holder)
    )]
    Locked {
        /// The session asked for.
        session: SessionId,
        /// The pid the lock file names as the holder's, when it names one: a file that is empty, cut short, from an
        /// earlier build or not a record names nobody, and the refusal says only that it is another client.
        holder: Option<u32>,
    },
    /// This process holds the session's lock: another handle of it is still open in this process. A handle that was
    /// dropped has let the lock go, whatever a command this process is starting holds of its descriptor. Said only when
    /// the lock file names this process's token ([`Holder`]).
    #[error(
        "held_here: session {session} is still held by this process — close the other handle of it, or go on in another session"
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
    /// A journal's first line is longer than [`FIRST_LINE_MAX`]: it is not a header tongs wrote.
    #[error(
        "first_line_too_long: the first line of session {session}'s journal is longer than {bound} — it is not a journal tongs wrote; read the file itself, or remove the session"
    )]
    FirstLineTooLong {
        /// The session.
        session: SessionId,
        /// The bound: [`FIRST_LINE_MAX`].
        bound: Bytes,
    },
    /// A ranged read asked for bytes past the end of session `session`'s journal.
    #[error(
        "range_out_of_bounds: session {session}'s journal is {available}, shorter than the {end} needed at offset {offset} — the journal was cut or replaced; restore it from a copy"
    )]
    RangeOutOfBounds {
        /// The session.
        session: SessionId,
        /// The byte offset asked for.
        offset: Bytes,
        /// The byte length asked for.
        len: Bytes,
        /// `offset + len` (saturated on overflow).
        end: Bytes,
        /// The journal's actual length on the store.
        available: Bytes,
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
    /// An image's blob is not there, or is not what its name says: the bytes cannot be sent.
    #[error(
        "image_unavailable: session {session}'s image {sha256} is {why} — a path that holds it cannot be sent; {}",
        why.next_step()
    )]
    ImageUnavailable {
        /// The session.
        session: SessionId,
        /// The image's hash, the blob's name.
        sha256: BlobHash,
        /// Whether no bytes were found or the bytes found are not the hash's.
        why: Unavailability,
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

/// Whether some process holds a session's lock at the instant a store is asked ([`DirStore::holding`]): the one fact a
/// reader that takes no lock has of the session being open elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holding {
    /// No process holds it: no client has the session open.
    Free,
    /// A process holds it: a client has the session open.
    Held,
    /// The lock could not be asked (its file cannot be opened or locked by this reader): neither is said.
    Unreadable,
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
    /// it is returned. A store that can read a part of a journal reads no further than the line, and none reads more
    /// than [`FIRST_LINE_MAX`]; this default reads the whole journal and cuts it, so a host's own store need not
    /// provide it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`]; [`StoreError::FirstLineTooLong`] when the line, newline included, is longer than
    /// [`FIRST_LINE_MAX`]; [`StoreError::Io`].
    fn read_first_line<'a>(
        &'a self,
        id: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            let mut bytes = self.read(id).await?;
            bytes.truncate(first_line_len(&bytes));
            first_line_within_bound(*id, bytes)
        })
    }

    /// Reads `ranges` from session `id`'s journal, returning each range's bytes in the same order. A store that can
    /// seek opens the journal once and reads only those spans; this default reads the whole journal and slices it, so
    /// a host's own store need not provide it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`]; [`StoreError::RangeOutOfBounds`] when any range reaches past the journal's end;
    /// [`StoreError::Io`].
    fn read_ranges<'a>(
        &'a self,
        id: &'a SessionId,
        ranges: &'a [ByteRange],
    ) -> BoxFuture<'a, Result<Vec<Vec<u8>>, StoreError>> {
        Box::pin(async move {
            if ranges.is_empty() {
                return Ok(Vec::new());
            }
            let bytes = self.read(id).await?;
            slice_ranges(*id, &bytes, ranges)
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
    /// [`StoreError::Locked`] when another holder has it, with its pid when the store knows it;
    /// [`StoreError::HeldHere`]
    /// when the holder is this process (a store that cannot tell holders apart answers `Locked`);
    /// [`StoreError::NotFound`]; [`StoreError::Io`].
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

/// Session `id`'s first line `line`, or [`StoreError::FirstLineTooLong`] when it is over [`FIRST_LINE_MAX`]: the one
/// check every store's `read_first_line` ends in.
fn first_line_within_bound(id: SessionId, line: Vec<u8>) -> Result<Vec<u8>, StoreError> {
    if Bytes::of_len(line.len()) > FIRST_LINE_MAX {
        return Err(StoreError::FirstLineTooLong {
            session: id,
            bound: FIRST_LINE_MAX,
        });
    }
    Ok(line)
}

/// Slices `ranges` out of `bytes`, returning [`StoreError::RangeOutOfBounds`] for any span past the end.
pub(crate) fn slice_ranges(
    id: SessionId,
    bytes: &[u8],
    ranges: &[ByteRange],
) -> Result<Vec<Vec<u8>>, StoreError> {
    let available = Bytes::of_len(bytes.len());
    let mut out = Vec::with_capacity(ranges.len());
    for &range in ranges {
        let end_u64 = range.offset.get().saturating_add(range.len.get());
        let end = Bytes::new(end_u64);
        let slice = range
            .offset
            .get()
            .checked_add(range.len.get())
            .and_then(|end| {
                let start = usize::try_from(range.offset.get()).ok()?;
                let end = usize::try_from(end).ok()?;
                bytes.get(start..end)
            })
            .ok_or(StoreError::RangeOutOfBounds {
                session: id,
                offset: range.offset,
                len: range.len,
                end,
                available,
            })?;
        out.push(slice.to_vec());
    }
    Ok(out)
}

/// How a refusal names the process the lock file says holds the lock: ` (process 4242)`, or nothing.
pub(crate) fn by(holder: Option<u32>) -> String {
    holder.map_or_else(String::new, |pid| format!(" (process {pid})"))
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

/// What [`BlobStore::put_blob`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Put {
    /// The blob was written.
    Written,
    /// An intact blob of that hash was there, and nothing was rewritten.
    Existed,
}

/// Where the images of a session's entries live (the vision design §b): one blob per image, named by the SHA-256 of
/// its bytes. A sibling of [`Store`], so a host's own journal store need not keep images.
///
/// The order that makes a crash harmless is the caller's: the blob is written first and the journal line that names
/// its hash after it, so a crash between the two leaves a blob no line names (the sweep at an open and at a
/// settle removes it), never a line whose blob was never written.
///
/// # Cancel safety
///
/// Dropped, a write has put the blob whole or not at all (written under a temporary name, synced, renamed), and a
/// removal has removed it or not. A read or a listing changes nothing.
pub trait BlobStore: Send + Sync {
    /// Writes `image`'s bytes as session `session`'s blob named by its hash: under a temporary name, synced, renamed
    /// into place, the directory synced. A blob of that hash that is there and intact is not rewritten; one that is
    /// there and damaged is replaced.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the session is not in the store; [`StoreError::Io`] when the disk refuses.
    fn put_blob<'a>(
        &'a self,
        session: &'a SessionId,
        image: &'a CheckedImage,
    ) -> BoxFuture<'a, Result<Put, StoreError>>;

    /// The bytes of blob `hash`, after checking that they hash to it.
    ///
    /// # Errors
    ///
    /// [`StoreError::ImageUnavailable`] with [`Unavailability::Missing`] when there is no such blob and with
    /// [`Unavailability::Damaged`] when the bytes are not the hash's; [`StoreError::Io`].
    fn read_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>>;

    /// The hashes of every blob of session `session`, in hash order. A file whose name is not a hash is not a blob.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`].
    fn blobs<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<BlobHash>, StoreError>>;

    /// Removes blob `hash` of session `session`; a blob that is not there is already removed.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`].
    fn remove_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<(), StoreError>>;
}

/// Where a session's working-tree snapshots live ("files follow the branch", `docs/ideas.md` §1): content-addressed
/// file blobs keyed by [`BlobDigest`] and immutable per-entry JSON manifests keyed by [`EntryId`]. A sibling of
/// [`Store`], so a host's own journal store need not keep snapshots and no global state is introduced (R18).
///
/// The crash-safe write order is the caller's: every blob referenced by a manifest is stored before the manifest
/// itself is written, so a crash mid-capture never leaves a manifest pointing at a missing blob.
///
/// # Cancel safety
///
/// Dropped, a blob or manifest write has replaced its file whole or not at all (written under a temporary name, synced,
/// renamed). Reads, existence checks, and listings change nothing.
pub trait SnapshotStore: Send + Sync {
    /// Whether session `session` already holds a blob file for `digest`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] when the backing store cannot be queried.
    fn has_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;

    /// Stores `bytes` as session `session`'s snapshot blob named by `digest` (atomic temp, sync, rename). An intact
    /// blob already present for `digest` returns [`Put::Existed`]; a newly written or repaired blob returns
    /// [`Put::Written`].
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the session is not in the store; [`StoreError::Io`] when the disk refuses.
    fn put_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Put, StoreError>>;

    /// Reads the raw bytes of snapshot blob `digest` for `session`, or `None` when absent.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] when reading fails for a reason other than `NotFound`.
    fn read_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>>;

    /// Stores the raw canonical JSON manifest bytes for `entry` in `session` atomically (temp, sync, rename).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the session is not in the store; [`StoreError::Io`] when the disk refuses.
    fn put_snapshot_manifest<'a>(
        &'a self,
        session: &'a SessionId,
        entry: EntryId,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Reads the raw manifest bytes for `entry` in `session`, or `None` when absent.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] when reading fails for a reason other than `NotFound`.
    fn read_snapshot_manifest<'a>(
        &'a self,
        session: &'a SessionId,
        entry: EntryId,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>>;

    /// Lists every [`EntryId`] that has a stored snapshot manifest in `session`, sorted ascending.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] when listing fails.
    fn snapshot_entries<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<EntryId>, StoreError>>;
}
