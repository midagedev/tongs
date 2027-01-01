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
use crate::ids::SessionId;
use crate::image::{BlobHash, CheckedImage, Unavailability};
use crate::units::Bytes;

// PIN(2026-12-11): design value, 16 MiB; the format bounds no header (the system text and the tool specs are the
// host's),
// so this is a choice, not a derivation. It is the bound the MCP reader puts on one message of a tool server
// (`MAX_MESSAGE`), the largest single line tongs reads from anywhere else; one server's tool listing, at most 256 tools
// of 8 KiB of description and 32 KiB of schema (`mcp/listing.rs`) is 10 MiB as sent, so a header holding one fits. The
// CLI's own system text, the project file, is at most 32 KiB (`app/project.rs`, 192 KiB with every byte escaped). A
// first line past it is not a header tongs wrote, and a read of one stops here instead of holding what it finds.
pub const FIRST_LINE_MAX: Bytes = Bytes::new(16 * 1024 * 1024);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteRange {
    pub offset: Bytes,
    pub len: Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Durability {
    Written,
    Synced,
}

pub struct StoreLock {
    _held: Box<dyn Send + Sync>,
}

impl StoreLock {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoreOp {
    Create,
    Read,
    Append,
    Truncate,
    Lock,
    List,
    ReadFacts,
    WriteFacts,
    ReadHistory,
    AppendHistory,
    PutBlob,
    ReadBlob,
    ListBlobs,
    RemoveBlob,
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
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(
        "not_found: no session {session} in the store; if it is open here, its file was deleted or moved — `tongs sessions` lists the ones there are"
    )]
    NotFound { session: SessionId },
    #[error("exists: session {session} is already in the store — make the session with a new id")]
    Exists { session: SessionId },
    #[error(
        "locked: session {session} is open in another client{} — close it there, or go on in another session (`tongs sessions` lists them)",
        by(*.holder)
    )]
    Locked {
        session: SessionId,
        holder: Option<u32>,
    },
    #[error(
        "held_here: session {session} is still held by this process — close the other handle of it, or go on in another session"
    )]
    HeldHere { session: SessionId },
    #[error(
        "bad_length: cannot cut session {session} to {to}; its journal is {len} — re-read the journal and retry"
    )]
    BadLength {
        session: SessionId,
        to: Bytes,
        len: Bytes,
    },
    #[error(
        "first_line_too_long: the first line of session {session}'s journal is longer than {bound} — it is not a journal tongs wrote; read the file itself, or remove the session"
    )]
    FirstLineTooLong { session: SessionId, bound: Bytes },
    #[error(
        "range_out_of_bounds: session {session}'s journal is {available}, shorter than the {end} needed at offset {offset} — the journal was cut or replaced; restore it from a copy"
    )]
    RangeOutOfBounds {
        session: SessionId,
        offset: Bytes,
        len: Bytes,
        end: Bytes,
        available: Bytes,
    },
    #[error("io: cannot {op} {}: {source} — check the path's permissions and the disk's free space", path.display())]
    Io {
        op: StoreOp,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "bad_facts: the fact file at {place} does not read ({why}) — probe the engine again, or delete the file"
    )]
    BadFacts {
        place: String,
        #[source]
        why: FactFileError,
    },
    #[error(
        "image_unavailable: session {session}'s image {sha256} is {why} — a path that holds it cannot be sent; {}",
        why.next_step()
    )]
    ImageUnavailable {
        session: SessionId,
        sha256: BlobHash,
        why: Unavailability,
    },
    #[error(
        "no_runtime: DirStore was called outside a tokio runtime — call it from a task on tokio"
    )]
    NoRuntime,
    #[error(
        "shut_down: the {op} did not finish because the runtime is shutting down — reopen the session"
    )]
    ShutDown { op: StoreOp },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holding {
    Free,
    Held,
    Unreadable,
}

pub trait Store: Send + Sync {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>>;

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

    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>>;

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>>;

    fn logs(&self, _id: &SessionId) -> Option<PathBuf> {
        None
    }
}

fn first_line_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(bytes.len(), |at| at + 1)
}

fn first_line_within_bound(id: SessionId, line: Vec<u8>) -> Result<Vec<u8>, StoreError> {
    if Bytes::of_len(line.len()) > FIRST_LINE_MAX {
        return Err(StoreError::FirstLineTooLong {
            session: id,
            bound: FIRST_LINE_MAX,
        });
    }
    Ok(line)
}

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

pub(crate) fn by(holder: Option<u32>) -> String {
    holder.map_or_else(String::new, |pid| format!(" (process {pid})"))
}

pub trait FactStore: Send + Sync {
    fn read_facts<'a>(
        &'a self,
        engine: &'a EngineId,
    ) -> BoxFuture<'a, Result<Option<EngineFacts>, StoreError>>;

    fn write_facts<'a>(
        &'a self,
        engine: &'a EngineId,
        facts: &'a EngineFacts,
    ) -> BoxFuture<'a, Result<(), StoreError>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Put {
    Written,
    Existed,
}

pub trait BlobStore: Send + Sync {
    fn put_blob<'a>(
        &'a self,
        session: &'a SessionId,
        image: &'a CheckedImage,
    ) -> BoxFuture<'a, Result<Put, StoreError>>;

    fn read_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>>;

    fn blobs<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<BlobHash>, StoreError>>;

    fn remove_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<(), StoreError>>;
}
