//! The journal (design §3.3): a session's append-only file of entries, the source of truth, opened under its lock.
//!
//! # Writes
//!
//! An entry is one append of one line. Some kinds are always synced (`started`, `head`, `policy`); for the rest the
//! caller names the durability, and the run asks for a sync where the design's list does (an `assistant` entry with
//! an effectful call, the `tool` entry of an effectful call, a run's last entry). Other appends become durable at the
//! next sync: one sync a text turn, three more for each effectful call.
//!
//! The journal knows where it stands against its store, one state at a time:
//!
//! ```text
//! Settled(Synced) --a written append lands--> Settled(Unsynced) --a sync, or a synced append, lands--> Settled(Synced)
//!        |                                            |
//!        +--a write goes out (append, settle)---------+------> Unsettled --a settle lands--> Settled(..)
//!                                                                 |  ^
//!                                                                 +--+ a sync: the store is synced, the journal stays so
//!
//! a journal made: Settled(Synced)
//! a journal opened: Settled(Unsynced), or Settled(Synced) when its repair wrote
//! ```
//!
//! A write whose future is dropped, or that fails, leaves the journal `Unsettled`: the store may hold a line, whole or
//! torn, that the tree does not, and nothing is written until [`Journal::settle`] reads the store again. A sync writes
//! no line, so a dropped or failed one leaves the journal as it was, and an unsettled journal may make one: it syncs
//! the store and stays unsettled.
//!
//! The lines an open journal reads were another handle's, whose last sync this handle cannot see (a run's future may
//! have been dropped before its sync, or its sync may have failed), so a journal opened clean owes one sync, which the
//! first run's end pays: a run's last entry is durable whichever handle wrote it (design §3.3).
//!
//! # Repair
//!
//! At [`Journal::open`], and at [`Journal::settle`] after a write that did not finish (a dropped future, a store
//! error):
//!
//! 1. a last line without its newline is cut, the only write that is not an append, and idempotent;
//! 2. each call on the active path with no `tool` entry gets one, synced: `interrupted` if a `started` entry names
//!    the call (and its assistant entry), else `not_run`;
//! 3. a path that ends in a `user` or `tool` entry stays so, for the run to resume;
//! 4. each blob file of the session that no entry names is removed (a crash between an image's blob and the line that
//!    names it leaves one), and the count is reported ([`Repair::blobs_removed`]).
//!
//! # Images
//!
//! The bytes of an image are a blob file named by their hash ([`BlobStore`]); the entry that names it holds the hash
//! only. [`Journal::put_image`] writes the blob, and only after it may the line that names it be appended
//! ([`JournalError::ImageNotPut`]), so a crash leaves a blob no line names and never a line whose blob was not
//! written. The blobs are read when a path is about to be projected, not for the whole tree: at
//! [`Journal::open_with_blobs`] and [`Journal::settle`] those of the active path, and at a move of the head
//! ([`Journal::load_path_images`]) those of the path it moves to. Only the images a request renders are read: those of
//! the entries from the last compaction's kept tail onward ([`projected_from`]); a blob before the cut stays in its file.
//! Each is checked against its hash into the tree's [`ImageSource`](crate::image::ImageSource) once and kept while it
//! is held. One that is missing or damaged does not fail the open, and the path that names it cannot be sent
//! (`ProjectionError::ImageUnavailable`).
//!
//! The bytes held come back to [`HELD_BYTES`], the images of one request, after every append that adds images or moves
//! the head, after a move of the head that is refused (`Journal::release_refused_move`), and at a settle
//! ([`Journal::settle`]); between those they are bounded (the derivation is the PIN of [`HELD_BYTES`]):
//!
//! - [`Journal::put_image`] and [`Journal::check_room`] refuse an image the request has no room for
//!   ([`JournalError::ImagesFull`]): a request carries at most [`IMAGES_PER_REQUEST`] images, whatever else is
//!   configured, and its blobs are at most [`HELD_BYTES`] together; the blob is not written. When the line that names
//!   images is appended, the images of other branches are let go, oldest first, down to the bound.
//! - A load ([`Journal::load_path_images`]) holds the request's images, and when they are over the bound alone none of
//!   the ones not held is read: the path is refused by name when it is sent (`image_unavailable`,
//!   [`Unavailability::OverBound`]), never held over the bound. That is a session written under another bound. It
//!   also keeps the images of the request being left, so while a head moves two requests' images are held, at most
//!   2 × [`HELD_BYTES`], until the line that moves the head is appended; when the move is refused, nothing is written
//!   and the head does not move, and the session lets go of what the move read (`Journal::release_refused_move`): the
//!   images of the active path's request stay and the others go, oldest first, down to the bound.
//! - The images of the path a head moved from are let go when the line that moves the head is appended.
//! - The images of a call are held from the write of their blobs until the line that names them: [`Journal::check_room`]
//!   admits them only while they, counted together and before the first blob is written, and the request's carry at most
//!   [`HELD_BYTES`], so they are at most what the request has room for, [`HELD_BYTES`] less what it carries. The calls of
//!   one answer are answered one at a time, and a call's `tool` entry is appended before the next call's images are
//!   judged, so only one call's images are ever pending, and a head does not move while a run is on.
//!
//! So a session holds at most 2 × [`HELD_BYTES`] = 157 286 400 B of file bytes: the reading of a move of the head is that
//! much, and a call's pending images come on top of at most [`HELD_BYTES`] (every move, made or refused, has left at most
//! that), so at most 2 × [`HELD_BYTES`] less what the request carries. A move whose future is dropped between its reading
//! and its line, by a host that goes on with the session, is the one case not covered (the chat drops one only at quit):
//! what it read stays held until the next append that adds images or moves the head.
//!
//! A line that is whole but not an entry is not repaired: it fails by name, since cutting it could cut history.

use std::fmt;
use std::sync::Arc;

use crate::BoxFuture;
use crate::clock::Clock;
use crate::engine::CallId;
use crate::entry::{
    Class, Entry, EntryBody, FieldBuf, Folder, FormatError, Kind, ToolEntry, ToolResult, Why,
};
use crate::ids::{EntryId, Ids, SessionId};
use crate::image::{
    BlobHash, CheckedImage, HELD_BYTES, IMAGES_PER_REQUEST, ImagesFull, Unavailability,
};
use crate::projection::{OpenCalls, ProjectionError, projected_from};
use crate::store::{
    BlobStore, ByteRange, Durability, FIRST_LINE_MAX, Store, StoreError, StoreLock,
};
use crate::tree::{
    ActiveWindow, EntryLocation, EntryMeta, EntryRef, LineHash, Tree, TreeError, hashes_of,
    images_named_by,
};
use crate::units::Bytes;

/// Why a shed entry could not be reloaded from its journal file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReloadCause {
    /// The journal file is missing or shorter than the entry's recorded byte range.
    Missing,
    /// The bytes at the entry's recorded offset no longer match its recorded line hash.
    Changed,
    /// The bytes at the entry's recorded offset could not be parsed as a journal entry.
    Malformed(String),
    /// The parsed entry's identity, parent, timestamp, or kind does not match the tree slot.
    Mismatched,
}

impl fmt::Display for ReloadCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("the journal file or line is missing"),
            Self::Changed => f.write_str("the journal line's bytes changed on disk"),
            Self::Malformed(why) => write!(f, "the journal line is malformed ({why})"),
            Self::Mismatched => f.write_str(
                "the reloaded entry does not match the slot's id, parent, timestamp, or kind",
            ),
        }
    }
}

/// Why a journal could not be opened, read or written.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A line is not an entry this build reads.
    #[error(transparent)]
    Format(#[from] FormatError),
    /// A line breaks a rule of the tree.
    #[error(transparent)]
    Tree(#[from] TreeError),
    /// An entry that would break guarantee 1 (every call answered, in call order, before the path goes on), refused
    /// before it is written; or a path read from the store that breaks it before its end, which no repair makes whole.
    #[error(transparent)]
    Path(#[from] ProjectionError),
    /// An entry names an image whose blob this journal did not write first.
    #[error(
        "image_not_put: entry {entry} names image {sha256}, whose blob was not written first — write it with put_image before the line that names it"
    )]
    ImageNotPut {
        /// The entry.
        entry: EntryId,
        /// The image's hash.
        sha256: BlobHash,
    },
    /// The request has no room for the image: it carries as many as one request may, or the session would hold more image
    /// bytes than it may. Refused before the blob is written.
    #[error("too_many_images: {room} — {next}", room = .0, next = .0.next_step())]
    ImagesFull(#[from] ImagesFull),
    /// An image to keep, and no blob store to keep it in.
    #[error(
        "no_blob_store: session {session} has nowhere to keep an image — give the harness a blob store (`HarnessConfig::blob_store`)"
    )]
    NoBlobStore {
        /// The session.
        session: SessionId,
    },
    /// The journal holds no whole line, so not even its header.
    #[error(
        "empty: session {session}'s journal holds no whole entry — the session was never written; start a new one"
    )]
    Empty {
        /// The session.
        session: SessionId,
    },
    /// An earlier write did not finish, so the file may hold a line this journal does not.
    #[error(
        "unsettled: a write to session {session} did not finish — settle the journal before writing again"
    )]
    Unsettled {
        /// The session.
        session: SessionId,
    },
    /// The header's line would be longer than a store reads ([`FIRST_LINE_MAX`]), so the session would be made and then
    /// refused by every later look at its first line; refused before anything is written.
    #[error(
        "header_too_large: the first line of session {session}'s journal would be {size}, over the {bound} a store reads (the system text is {system}, the tool specs {tools}) — shorten the system text or give the session fewer tools"
    )]
    HeaderTooLarge {
        /// The session.
        session: SessionId,
        /// The line's length, its newline included.
        size: Bytes,
        /// The bound: [`FIRST_LINE_MAX`].
        bound: Bytes,
        /// The header's system text.
        system: Bytes,
        /// The header's tool specs, as they are written.
        tools: Bytes,
    },
    /// A shed entry could not be reloaded from the journal file (missing, truncated, edited, or malformed).
    #[error(
        "entry_unavailable: session {session}'s entry {entry} at line {line} could not be reloaded ({why}) — the journal was moved, truncated, or edited; restore it from a copy or reopen the session"
    )]
    EntryUnavailable {
        /// The session.
        session: SessionId,
        /// The shed entry.
        entry: EntryId,
        /// Its 1-based journal line number.
        line: u64,
        /// Why the reload failed.
        why: ReloadCause,
    },
}

/// What a repair did (design §3.3), for the `journal_repaired` event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Repair {
    /// The bytes of a torn last line that were cut; zero when the journal ended whole.
    pub cut: Bytes,
    /// The calls answered by the repair, in call order.
    pub calls: Vec<RepairedCall>,
    /// The blob files removed because no entry names them.
    pub blobs_removed: u32,
}

impl Repair {
    /// Whether the repair changed nothing at all: no line cut, no call answered, no blob removed. A repair that only
    /// removed an orphan blob is not clean: the host tells the person of it (`journal_repaired` carries
    /// [`Repair::blobs_removed`]), and a host that read "clean" as "nothing to say" would never say it.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        !self.wrote() && self.blobs_removed == 0
    }

    /// Whether the repair wrote to the journal: it cut a line or answered a call. This, and not [`Repair::is_clean`],
    /// is what the journal's durability reads: a cut syncs and the answers are one synced append, while removing a blob
    /// writes no line and syncs nothing.
    pub(crate) fn wrote(&self) -> bool {
        self.cut != Bytes::new(0) || !self.calls.is_empty()
    }
}

/// A call a repair answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepairedCall {
    /// The call.
    pub call: CallId,
    /// `interrupted` (a `started` entry named it) or `not_run`.
    pub result: ToolResult,
}

/// A session's journal, open under its lock: the tree replayed from it and the length of its whole lines.
pub struct Journal {
    /// Where it lives.
    store: Arc<dyn Store>,
    /// Which session.
    session: SessionId,
    /// The session's lock, released when the journal drops.
    _lock: StoreLock,
    /// Where the images' blobs are kept, when anywhere.
    blobs: Option<Arc<dyn BlobStore>>,
    /// The entries, as written.
    tree: Tree,
    /// The bytes of whole lines on the store.
    len: Bytes,
    /// The active path's calls still waiting for their `tool` entries.
    calls: OpenCalls,
    /// Where the journal stands against its store.
    standing: Standing,
}

/// Where a journal stands against its store (the module's diagram).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    /// The tree holds the store's whole lines.
    Settled(Tail),
    /// A write did not finish: its future was dropped, or the store failed. The store may hold a line, whole or torn,
    /// that the tree does not.
    Unsettled,
}

/// Whether lines a settled journal wrote wait for a sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    /// None does: every line the journal wrote since it was opened, or since its last sync, is durable.
    Synced,
    /// A line was written after the last sync; the next sync makes it durable, with every line before it.
    Unsynced,
}

impl Tail {
    /// The tail once a write at `durability` landed: a synced write makes every earlier line durable too.
    const fn after(durability: Durability) -> Self {
        match durability {
            Durability::Synced => Self::Synced,
            Durability::Written => Self::Unsynced,
        }
    }
}

impl Standing {
    /// The standing once a settle that started at `self` landed with `repair`. A repair that cut a line or answered a
    /// call synced the store (a cut syncs, and the answers are one synced append), so every line is durable; a clean
    /// one wrote nothing, so the tail is as it was, and unsynced after a write that did not finish, since that line
    /// may have landed without its sync.
    fn settled(self, repair: &Repair) -> Self {
        if repair.wrote() {
            return Self::Settled(Tail::Synced);
        }
        match self {
            Self::Settled(tail) => Self::Settled(tail),
            Self::Unsettled => Self::Settled(Tail::Unsynced),
        }
    }
}

/// What [`load`] read and repaired.
struct Loaded {
    /// The tree, repair entries included.
    tree: Tree,
    /// The bytes of whole lines on the store after the repair.
    len: Bytes,
    /// The active path's open calls: none, once repaired.
    calls: OpenCalls,
    /// What the repair did.
    repair: Repair,
}

impl std::fmt::Debug for Journal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Journal")
            .field("session", &self.session)
            .field("entries", &self.tree.len())
            .field("len", &self.len)
            .field("standing", &self.standing)
            .finish_non_exhaustive()
    }
}

/// The durability a kind always gets, whatever the caller asked (design §3.3: every `started`, `head` and `policy`; a
/// `command`, whose effect has happened already and is not a run's, so no run's last sync follows it; an `engine`, which
/// is no run's either and which a reopened session reads to know where it was left; an `inbox` record, which is rare and
/// which a reopened session reads to know how far the file was read; a `todo` record, the person's edit of the list,
/// which is no run's).
const fn floor(kind: Kind) -> Durability {
    match kind {
        Kind::Started
        | Kind::Head
        | Kind::Policy
        | Kind::Command
        | Kind::Engine
        | Kind::Inbox
        | Kind::Todo => Durability::Synced,
        Kind::Header
        | Kind::User
        | Kind::Assistant
        | Kind::Tool
        | Kind::Cut
        | Kind::Note
        | Kind::Hook
        | Kind::Partial
        | Kind::Refused
        | Kind::Empty
        | Kind::Fact
        | Kind::HookEffect => Durability::Written,
    }
}

impl Journal {
    /// Makes session `session` with `root` (its first `header`) as the journal's one line, and takes its lock.
    ///
    /// # Errors
    ///
    /// [`JournalError::Tree`] when `root` is not a header without a parent; [`JournalError::HeaderTooLarge`] when its
    /// line is longer than [`FIRST_LINE_MAX`] (nothing is written); [`JournalError::Store`] when the store refuses
    /// ([`StoreError::Exists`] for a taken id).
    ///
    /// # Cancel safety
    ///
    /// Dropped, the session exists whole or not at all (the store writes it under a temporary name and renames it
    /// into place), and no lock is held.
    pub async fn create(
        store: Arc<dyn Store>,
        session: SessionId,
        root: Entry,
    ) -> Result<Self, JournalError> {
        let root = Arc::new(root);
        let mut line = Vec::new();
        root.write_line(&mut line)?;
        let location = EntryLocation::of_line(1, Bytes::new(0), &line);
        let tree = Tree::new_backed(Arc::clone(&root), location)?;
        let size = Bytes::of_len(line.len());
        // `Tree::new` took `root` for a header, so this is the check of every header: a line no store reads back is
        // refused here, where the system text and the tool specs that made it long can still be named.
        if let EntryBody::Header(header) = &root.body
            && size > FIRST_LINE_MAX
        {
            return Err(JournalError::HeaderTooLarge {
                session,
                size,
                bound: FIRST_LINE_MAX,
                system: Bytes::of_len(header.system.len()),
                tools: Bytes::of_len(
                    header
                        .tools
                        .as_ref()
                        .map_or(0, |specs| specs.as_json().len()),
                ),
            });
        }
        store.create(&session, &line).await?;
        let lock = store.lock(&session).await?;
        Ok(Self {
            store,
            session,
            _lock: lock,
            blobs: None,
            tree,
            len: size,
            calls: OpenCalls::default(),
            standing: Standing::Settled(Tail::Synced),
        })
    }

    /// Takes session `session`'s lock, reads its journal and repairs it.
    ///
    /// # Errors
    ///
    /// [`JournalError::Store`] ([`StoreError::Locked`] while another client has it open, [`StoreError::HeldHere`] while this
    /// process does, [`StoreError::NotFound`]);
    /// [`JournalError::Format`] and [`JournalError::Tree`] for a line that is not an entry or breaks the tree;
    /// [`JournalError::Path`] when the active path breaks guarantee 1 before its end; [`JournalError::Empty`].
    ///
    /// # Cancel safety
    ///
    /// Dropped, the lock is released. The cut may have happened, and the repair's `tool` entries were appended
    /// whole or not at all; both are idempotent, so the next open repairs what is left.
    pub async fn open(
        store: Arc<dyn Store>,
        session: SessionId,
        clock: &dyn Clock,
        ids: &dyn Ids,
    ) -> Result<(Self, Repair), JournalError> {
        Self::open_with_blobs(store, None, session, clock, ids).await
    }

    /// [`Journal::open`] with the store `blobs` that keeps the images: the blobs no entry names are removed (counted
    /// in [`Repair::blobs_removed`]) and the images the entries name are read and checked. Without `blobs`, no image
    /// can be had: every one an entry names is missing.
    ///
    /// # Errors
    ///
    /// The errors of [`Journal::open`]; [`JournalError::Store`] when the blob store fails for a reason other than a
    /// blob that is missing or damaged (those do not fail the open).
    ///
    /// # Cancel safety
    ///
    /// As [`Journal::open`]; a blob removed is removed, and the next open finds the rest.
    pub async fn open_with_blobs(
        store: Arc<dyn Store>,
        blobs: Option<Arc<dyn BlobStore>>,
        session: SessionId,
        clock: &dyn Clock,
        ids: &dyn Ids,
    ) -> Result<(Self, Repair), JournalError> {
        let lock = store.lock(&session).await?;
        let loaded = load(store.as_ref(), session, clock, ids).await?;
        let mut repair = loaded.repair;
        let mut journal = Self {
            store,
            session,
            _lock: lock,
            blobs,
            tree: loaded.tree,
            len: loaded.len,
            calls: loaded.calls,
            // The lines read were another handle's: whether they reached the disk is not known here, so a clean open
            // owes a sync; a repair that wrote synced the store (the module's diagram).
            standing: Standing::Settled(Tail::Unsynced).settled(&repair),
        };
        repair.blobs_removed = journal.sweep_blobs().await?;
        let active = journal.tree.active_projected();
        journal.load_path_images(&active).await?;
        Ok((journal, repair))
    }

    /// Keeps this journal's images in `blobs`. For a journal made by [`Journal::create`], which has none to read or
    /// sweep yet; [`Journal::open_with_blobs`] does it for one opened.
    #[must_use]
    pub fn with_blobs(mut self, blobs: Option<Arc<dyn BlobStore>>) -> Self {
        self.blobs = blobs;
        self
    }

    /// Writes `image`'s bytes as the session's blob named by its hash and holds them in the tree: the step before the
    /// line that names the image, which [`Journal::append`] refuses without ([`JournalError::ImageNotPut`]). A blob of
    /// that hash that is there and intact is not rewritten.
    ///
    /// # Errors
    ///
    /// [`JournalError::Unsettled`] after a write that did not finish; [`JournalError::NoBlobStore`] when the journal
    /// has no blob store; [`JournalError::ImagesFull`] when the request has no room for the image
    /// ([`Journal::check_room`]; nothing was written); [`JournalError::Store`] when the store refuses.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the blob was written whole or not at all, and no line was written: a blob left that no line names is
    /// removed by the next [`Journal::open_with_blobs`] or [`Journal::settle`].
    pub async fn put_image(&mut self, image: &CheckedImage) -> Result<(), JournalError> {
        self.put_image_within(image, HELD_BYTES).await
    }

    /// [`Journal::put_image`] under a bound of `budget` bytes in place of [`HELD_BYTES`].
    async fn put_image_within(
        &mut self,
        image: &CheckedImage,
        budget: Bytes,
    ) -> Result<(), JournalError> {
        if self.is_unsettled() {
            return Err(JournalError::Unsettled {
                session: self.session,
            });
        }
        let Some(blobs) = self.blobs.clone() else {
            return Err(JournalError::NoBlobStore {
                session: self.session,
            });
        };
        self.room_within(&[image], budget)?;
        blobs.put_blob(&self.session, image).await?;
        self.tree.images_mut().hold(image);
        Ok(())
    }

    /// Whether the request the active path sends has room for `adding` more images: [`IMAGES_PER_REQUEST`] of them at
    /// most (each time an image is named counts, so a file read twice is two), and their blobs, each once, within
    /// [`HELD_BYTES`]. The request is what [`projected_from`] says it renders. This is the rule that holds whether or not
    /// the host configured a `context`, and it reads the journal alone: nothing is written.
    ///
    /// # Errors
    ///
    /// [`ImagesFull`] with what is over: the count, else the bytes.
    pub fn check_room(&self, adding: &[&CheckedImage]) -> Result<(), ImagesFull> {
        self.room_within(adding, HELD_BYTES)
    }

    /// [`Journal::check_room`] under a bound of `budget` bytes in place of [`HELD_BYTES`].
    fn room_within(&self, adding: &[&CheckedImage], budget: Bytes) -> Result<(), ImagesFull> {
        let named = images_named_by(&self.tree.active_projected());
        if named.len().saturating_add(adding.len()) > IMAGES_PER_REQUEST {
            return Err(ImagesFull::Count {
                carried: named.len(),
                limit: IMAGES_PER_REQUEST,
            });
        }
        let mut seen: Vec<BlobHash> = Vec::with_capacity(named.len() + adding.len());
        let (mut carried, mut new) = (0_u64, 0_u64);
        for (hash, bytes) in &named {
            if !seen.contains(hash) {
                seen.push(*hash);
                carried = carried.saturating_add(bytes.get());
            }
        }
        for image in adding {
            if !seen.contains(&image.sha256()) {
                seen.push(image.sha256());
                new = new.saturating_add(Bytes::of_len(image.bytes().len()).get());
            }
        }
        if carried.saturating_add(new) > budget.get() {
            return Err(ImagesFull::Bytes {
                carried: Bytes::new(carried),
                adding: Bytes::new(new),
                limit: budget,
            });
        }
        Ok(())
    }

    /// Lets go of the held images of other branches, oldest first, until at most `budget` bytes are held, keeping the
    /// images the active path's request renders. Done when a line is appended that adds images to the active path or
    /// moves the head: the images of the path a head moved from are let go once it has moved.
    fn trim_within(&mut self, budget: Bytes) {
        let keep = hashes_of(&self.tree.active_projected());
        self.tree.images_mut().trim(&keep, budget);
    }

    /// Lets go of the images a move of the head that was refused read, as an append that moves the head does: those of
    /// the active path's request stay, and the others go, oldest first, down to [`HELD_BYTES`]. A move reads the images of
    /// the path it moves to beside the active path's, and when the path cannot be sent, nothing is appended, so nothing
    /// else would let them go.
    pub(crate) fn release_refused_move(&mut self) {
        self.trim_within(HELD_BYTES);
    }

    /// Removes the session's blobs that no entry of the tree names, and says how many.
    async fn sweep_blobs(&self) -> Result<u32, JournalError> {
        let Some(blobs) = &self.blobs else {
            return Ok(0);
        };
        let named = self.tree.image_hashes();
        let mut removed = 0_u32;
        for hash in blobs.blobs(&self.session).await? {
            if named.binary_search(&hash).is_err() {
                blobs.remove_blob(&self.session, hash).await?;
                removed = removed.saturating_add(1);
            }
        }
        Ok(removed)
    }

    /// Reads the blob of every image the request `path` sends renders that the tree does not hold, checking each against
    /// its hash (the bytes of a hash held are verified once, when they are taken, and not again while held), then lets
    /// go of the oldest held images of other paths until at most [`HELD_BYTES`] are held, the images the active path's
    /// request renders and `path`'s excepted. A blob that is missing or damaged is recorded as such and does not fail
    /// the call (it is read again by the next call that names it, so a blob put back is found); without a blob store
    /// every one is missing. A request whose images alone are over [`HELD_BYTES`] is not read: each image of it that is
    /// not held is recorded [`Unavailability::OverBound`], and the path is refused by name when it is sent.
    ///
    /// The path is the one about to be projected: a journal does not read the images of every branch when it opens, nor
    /// those before a compaction's cut, which no request renders ([`projected_from`]).
    ///
    /// # Errors
    ///
    /// [`JournalError::Store`] when the blob store fails for a reason other than a blob that is missing or damaged.
    ///
    /// # Cancel safety
    ///
    /// Reads only. Dropped, the images read so far are held and the rest are read by the next call.
    pub async fn load_path_images(&mut self, path: &[Arc<Entry>]) -> Result<(), JournalError> {
        self.load_within(path, HELD_BYTES).await
    }

    /// [`Journal::load_path_images`] under a bound of `budget` bytes in place of [`HELD_BYTES`].
    async fn load_within(
        &mut self,
        path: &[Arc<Entry>],
        budget: Bytes,
    ) -> Result<(), JournalError> {
        let active = self.tree.active_projected();
        let blobs = self.blobs.clone();
        let mut keep = Vec::new();
        for entries in [projected_from(path), active] {
            let wanted = wanted_blobs(&entries);
            let over = wanted
                .iter()
                .fold(0_u64, |all, (_, bytes)| all.saturating_add(bytes.get()))
                > budget.get();
            for &(hash, _) in &wanted {
                keep.push(hash);
                if self.tree.images().holds(hash) {
                    continue;
                }
                if over {
                    self.tree.images_mut().lose(hash, Unavailability::OverBound);
                    continue;
                }
                let Some(blobs) = &blobs else {
                    self.tree.images_mut().lose(hash, Unavailability::Missing);
                    continue;
                };
                match blobs.read_blob(&self.session, hash).await {
                    Ok(bytes) => self.tree.images_mut().offer(hash, bytes),
                    Err(StoreError::ImageUnavailable { why, .. }) => {
                        self.tree.images_mut().lose(hash, why);
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        crate::sort::ord(&mut keep);
        keep.dedup();
        self.tree.images_mut().trim(&keep, budget);
        Ok(())
    }

    /// Reads session `session`'s tree without its lock and without writing: a torn last line is left out, not cut,
    /// and unanswered calls stay unanswered. For a viewer while another client has the session open.
    ///
    /// # Errors
    ///
    /// [`JournalError::Store`], [`JournalError::Format`], [`JournalError::Tree`], [`JournalError::Empty`].
    ///
    /// # Cancel safety
    ///
    /// It writes nothing; dropped, nothing happened.
    pub async fn view(store: &dyn Store, session: SessionId) -> Result<Tree, JournalError> {
        Ok(Self::peek(store, session).await?.0)
    }

    /// Reads session `session`'s tree as [`Journal::view`] does, with the count of bytes after its last whole line
    /// that were left out: a write in flight in another client, or a torn line the next open cuts. One read and one
    /// pass over the lines.
    ///
    /// # Errors
    ///
    /// As [`Journal::view`].
    ///
    /// # Cancel safety
    ///
    /// It writes nothing; dropped, nothing happened.
    pub async fn peek(
        store: &dyn Store,
        session: SessionId,
    ) -> Result<(Tree, Bytes), JournalError> {
        let bytes = store.read(&session).await?;
        let whole = whole_lines(&bytes);
        let pending = Bytes::of_len(bytes.len() - whole.len());
        Ok((replay(whole, session, ReplayBacking::Unbacked)?, pending))
    }

    /// The work folder session `session` was started in, read from the first line of its journal alone: the header,
    /// the only line that records it. Nothing after that line is read, so a journal whose later lines are damaged
    /// answers here, and [`Journal::open`] refuses it with its own words. Without the lock, and writing nothing.
    ///
    /// # Errors
    ///
    /// [`JournalError::Store`]; [`JournalError::Empty`] when the first line is not whole; [`JournalError::Format`]
    /// when it is not an entry this build reads; [`JournalError::Tree`] when it is not a header without a parent.
    ///
    /// # Cancel safety
    ///
    /// It writes nothing; dropped, nothing happened.
    pub async fn folder(store: &dyn Store, session: SessionId) -> Result<Folder, JournalError> {
        let bytes = store.read_first_line(&session).await?;
        let Some(line) = bytes.strip_suffix(b"\n") else {
            return Err(JournalError::Empty { session });
        };
        let root = Entry::from_line(line, 1)?;
        match (&root.body, root.parent) {
            (EntryBody::Header(header), None) => Ok(header.folder.clone()),
            (_, parent) => Err(JournalError::Tree(TreeError::BadRoot {
                line: 1,
                kind: root.kind(),
                parent,
            })),
        }
    }

    /// Appends `entry` as one line, as durable as `durability` asks or the kind's floor requires, whichever is more.
    ///
    /// # Errors
    ///
    /// [`JournalError::Unsettled`] after a write that did not finish; [`JournalError::Tree`] when the entry breaks a
    /// rule of the tree and [`JournalError::Path`] when it breaks guarantee 1 (in both, nothing is written);
    /// [`JournalError::Store`] when the store fails, after which the journal is unsettled.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the line was written whole, torn or not at all, and the journal is unsettled: the next append fails
    /// with [`JournalError::Unsettled`] until [`Journal::settle`] reads the store again (design §3.3: the repair at
    /// the next call of a session whose run future was dropped).
    pub async fn append(
        &mut self,
        entry: Entry,
        durability: Durability,
    ) -> Result<Arc<Entry>, JournalError> {
        self.append_within(entry, durability, HELD_BYTES).await
    }

    /// [`Journal::append`] under a bound of `budget` bytes in place of [`HELD_BYTES`] for what it lets go of.
    async fn append_within(
        &mut self,
        entry: Entry,
        durability: Durability,
        budget: Bytes,
    ) -> Result<Arc<Entry>, JournalError> {
        match self.standing {
            Standing::Settled(Tail::Synced | Tail::Unsynced) => {}
            Standing::Unsettled => {
                return Err(JournalError::Unsettled {
                    session: self.session,
                });
            }
        }
        self.tree.check(&entry)?;
        self.check_images(&entry)?;
        let (calls, reloaded) = self.calls_with(&entry).await?;
        let mut line = Vec::with_capacity(512);
        entry.write_line(&mut line)?;
        let durability = durability.max(floor(entry.kind()));

        // Unsettled while the line is out: a future dropped at this await, or a store that fails, leaves it so.
        self.standing = Standing::Unsettled;
        self.store.append(&self.session, &line, durability).await?;
        self.standing = Standing::Settled(Tail::after(durability));

        let line_num = u64::try_from(self.tree.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let location = EntryLocation::of_line(line_num, self.len, &line);
        let entry = Arc::new(entry);
        if !reloaded.is_empty() {
            self.tree.install_reloaded(reloaded);
        }
        self.tree.push_backed(Arc::clone(&entry), location)?;
        self.calls = calls;
        self.len = self
            .len
            .checked_add(Bytes::of_len(line.len()))
            .unwrap_or(Bytes::new(u64::MAX));
        let is_head = matches!(entry.body, EntryBody::Head(_));
        let is_compaction = matches!(
            &entry.body,
            EntryBody::Header(header) if matches!(header.why, Why::Compaction(_))
        );
        if is_head || is_compaction {
            self.tree.shed_for_active();
        }
        if is_head || is_compaction || !hashes_of(std::slice::from_ref(&entry)).is_empty() {
            self.trim_within(budget);
        }
        Ok(entry)
    }

    /// Reads the store again and repairs, as [`Journal::open`] does, keeping the lock. Run it when an append did not
    /// finish; on a settled journal it finds nothing to repair.
    ///
    /// # Errors
    ///
    /// The errors of [`Journal::open`] but `Locked`; the journal stays unsettled.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the journal stays unsettled; the cut and the repair entries are idempotent, so the next settle
    /// finishes them.
    pub async fn settle(
        &mut self,
        clock: &dyn Clock,
        ids: &dyn Ids,
    ) -> Result<Repair, JournalError> {
        // Unsettled while the store is read and repaired: a future dropped at an await here, or a store that fails,
        // leaves it so.
        let before = std::mem::replace(&mut self.standing, Standing::Unsettled);
        let loaded = load(self.store.as_ref(), self.session, clock, ids).await?;
        let mut repair = loaded.repair;
        // The image bytes this journal holds are carried into the tree it read; a blob a dropped write left, which no
        // line names, is swept, and what the lines name that is not held yet is read.
        let images = std::mem::take(self.tree.images_mut());
        self.tree = loaded.tree;
        *self.tree.images_mut() = images;
        self.len = loaded.len;
        self.calls = loaded.calls;
        repair.blobs_removed = self.sweep_blobs().await?;
        let active = self.tree.active_projected();
        self.load_path_images(&active).await?;
        self.standing = before.settled(&repair);
        Ok(repair)
    }

    /// Refuses `entry` when it names an image whose bytes this journal does not hold: the blob is written before the
    /// line, never after.
    fn check_images(&self, entry: &Entry) -> Result<(), JournalError> {
        let named: Vec<BlobHash> = match &entry.body {
            EntryBody::User(user) => user.image.iter().map(|image| image.sha256).collect(),
            EntryBody::Tool(tool) => tool
                .result
                .images()
                .iter()
                .map(|image| image.sha256)
                .collect(),
            EntryBody::Header(_)
            | EntryBody::Assistant(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_)
            | EntryBody::Policy(_) => Vec::new(),
        };
        match named
            .into_iter()
            .find(|&sha256| !self.tree.images().holds(sha256))
        {
            Some(sha256) => Err(JournalError::ImageNotPut {
                entry: entry.id,
                sha256,
            }),
            None => Ok(()),
        }
    }

    /// Makes every line the journal wrote durable: one sync of the store when a written line waits for one, nothing
    /// when none does (design §3.3: a run's last entry is synced however the run ends). An unsettled journal makes the
    /// sync too, since a sync writes no line and cannot tear one, so the lines written before the failed write are
    /// durable all the same; it stays unsettled, and says so.
    ///
    /// # Errors
    ///
    /// [`JournalError::Unsettled`] after a write that did not finish, once the store was synced: the journal is not
    /// whole until [`Journal::settle`] repairs it; [`JournalError::Store`] when the sync fails, after which the lines
    /// still wait for one.
    ///
    /// # Cancel safety
    ///
    /// A sync writes no line. Dropped, the lines are as durable as the store got them and still wait for a sync, and
    /// the journal stands as before.
    pub async fn sync(&mut self) -> Result<(), JournalError> {
        match self.standing {
            Standing::Settled(Tail::Synced) => Ok(()),
            Standing::Settled(Tail::Unsynced) => {
                // An empty synced append is the store's sync of what is already written.
                self.store
                    .append(&self.session, &[], Durability::Synced)
                    .await?;
                self.standing = Standing::Settled(Tail::Synced);
                Ok(())
            }
            Standing::Unsettled => {
                self.store
                    .append(&self.session, &[], Durability::Synced)
                    .await?;
                Err(JournalError::Unsettled {
                    session: self.session,
                })
            }
        }
    }

    /// Checks `entry` against guarantee 1 on the path it extends, reloading a target path's live window from the store
    /// when a `head` or off-head path entry targets shed entries.
    async fn calls_with(
        &self,
        entry: &Entry,
    ) -> Result<(OpenCalls, Vec<(usize, Arc<Entry>)>), JournalError> {
        if let EntryBody::Head(_) = &entry.body {
            return self.calls_slow(entry).await;
        }
        match (entry.kind().class(), entry.parent) {
            (Class::Path, Some(parent)) if parent == self.tree.active_entry() => {
                let mut calls = self.calls.clone();
                calls.observe(entry)?;
                Ok((calls, Vec::new()))
            }
            (Class::Path, Some(_)) => self.calls_slow(entry).await,
            (Class::Path | Class::OffPath | Class::Side, _) => Ok((self.calls.clone(), Vec::new())),
        }
    }

    /// Cold path of [`Journal::calls_with`] for `head` moves and off-head path appends (boxed so `append_within`
    /// callers do not inline `load_window`'s state machine).
    #[inline(never)]
    fn calls_slow<'a>(
        &'a self,
        entry: &'a Entry,
    ) -> BoxFuture<'a, Result<(OpenCalls, ReloadedEntries), JournalError>> {
        Box::pin(async move {
            if let EntryBody::Head(head) = &entry.body {
                if !self.calls.waiting().is_empty() {
                    return Err(JournalError::Path(ProjectionError::CallsPending {
                        calls: self.calls.waiting().iter().cloned().collect(),
                    }));
                }
                let Some((window, reloaded)) =
                    load_window(self.store.as_ref(), self.session, &self.tree, head.to).await?
                else {
                    return Ok((OpenCalls::default(), Vec::new()));
                };
                let calls = open_calls_for_window(&window)?;
                return Ok((calls, reloaded));
            }
            if let Some(parent) = entry.parent
                && let Some((window, _)) =
                    load_window(self.store.as_ref(), self.session, &self.tree, parent).await?
            {
                open_calls_for_window(&window)?.observe(entry)?;
            }
            Ok((self.calls.clone(), Vec::new()))
        })
    }

    /// Drops the bodies of entries outside the active path's live projection window, returning how many entries were
    /// shed. Shed entries remain addressable by id and reload on demand from the journal.
    pub fn shed_inactive(&mut self) -> usize {
        self.tree.shed_for_active()
    }

    /// Returns entry `id`, reloading its line from the journal on demand if its body was shed.
    ///
    /// # Errors
    ///
    /// [`JournalError::EntryUnavailable`] when the shed entry's line is missing, changed, malformed, or mismatched;
    /// [`JournalError::Store`] on other store I/O failures.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the journal and store unchanged.
    pub async fn reload_entry(&self, id: EntryId) -> Result<Option<Arc<Entry>>, JournalError> {
        let Some(slot) = self.tree.slot(id) else {
            return Ok(None);
        };
        match slot {
            EntryRef::Resident(entry) => Ok(Some(Arc::clone(entry))),
            EntryRef::Shed(_) => {
                let Some(idx) = self.tree.slot_index(id) else {
                    return Ok(None);
                };
                let reloaded =
                    reload_slots(self.store.as_ref(), self.session, &self.tree, &[idx]).await?;
                Ok(reloaded.into_iter().next().map(|(_, entry)| entry))
            }
        }
    }

    /// Returns a cloned [`Tree`] with every shed entry reloaded and verified from the journal.
    ///
    /// # Errors
    ///
    /// [`JournalError::EntryUnavailable`] when any shed entry's line is missing, changed, malformed, or mismatched;
    /// [`JournalError::Store`] on other store I/O failures.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the journal and store unchanged.
    pub async fn hydrate_tree(&self) -> Result<Tree, JournalError> {
        hydrate_tree(self.store.as_ref(), self.session, &self.tree).await
    }

    /// The store backing this journal.
    pub(crate) fn store(&self) -> &Arc<dyn Store> {
        &self.store
    }

    /// The tree as written.
    #[must_use]
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// The session.
    #[must_use]
    pub fn session(&self) -> SessionId {
        self.session
    }

    /// The bytes of the journal's whole lines.
    #[must_use]
    pub fn len(&self) -> Bytes {
        self.len
    }

    /// Whether the journal is empty: never, since a journal starts with its header; here for the `len` convention.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == Bytes::new(0)
    }

    /// Whether a write did not finish and [`Journal::settle`] is due.
    #[must_use]
    pub fn is_unsettled(&self) -> bool {
        match self.standing {
            Standing::Settled(Tail::Synced | Tail::Unsynced) => false,
            Standing::Unsettled => true,
        }
    }
}

/// Pairs of `(slot_index, Entry)` reloaded from the journal.
pub(crate) type ReloadedEntries = Vec<(usize, Arc<Entry>)>;

/// A materialized path window paired with any shed entries reloaded for it.
pub(crate) type LoadedWindow = Option<(ActiveWindow, ReloadedEntries)>;

/// Verifies and parses `chunks` returned by `Store::read_ranges` against `locations`.
#[inline(never)]
fn verify_reloaded_chunks(
    session: SessionId,
    locations: &[(usize, EntryMeta, EntryLocation)],
    chunks: &[Vec<u8>],
) -> Result<ReloadedEntries, JournalError> {
    if chunks.len() != locations.len() {
        if let Some((_, meta, loc)) = locations.get(chunks.len()).or_else(|| locations.first()) {
            return Err(JournalError::EntryUnavailable {
                session,
                entry: meta.id,
                line: loc.line(),
                why: ReloadCause::Missing,
            });
        }
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(locations.len());
    let mut buf = FieldBuf::new();
    for (&(slot_idx, meta, loc), raw) in locations.iter().zip(chunks) {
        if LineHash::of(raw) != loc.hash() {
            return Err(JournalError::EntryUnavailable {
                session,
                entry: meta.id,
                line: loc.line(),
                why: ReloadCause::Changed,
            });
        }
        let Some(content) = raw.strip_suffix(b"\n") else {
            return Err(JournalError::EntryUnavailable {
                session,
                entry: meta.id,
                line: loc.line(),
                why: ReloadCause::Malformed("missing trailing newline".to_owned()),
            });
        };
        let entry = match Entry::from_line_in(content, loc.line(), &mut buf) {
            Ok(entry) => entry,
            Err(error) => {
                return Err(JournalError::EntryUnavailable {
                    session,
                    entry: meta.id,
                    line: loc.line(),
                    why: ReloadCause::Malformed(error.to_string()),
                });
            }
        };
        if entry.id != meta.id
            || entry.parent != meta.parent
            || entry.at != meta.at
            || entry.kind() != meta.kind
        {
            return Err(JournalError::EntryUnavailable {
                session,
                entry: meta.id,
                line: loc.line(),
                why: ReloadCause::Mismatched,
            });
        }
        out.push((slot_idx, Arc::new(entry)));
    }
    Ok(out)
}

/// Maps a `StoreError` from `read_ranges` to a named `JournalError::EntryUnavailable` where applicable.
#[inline(never)]
fn map_range_error(
    session: SessionId,
    locations: &[(usize, EntryMeta, EntryLocation)],
    error: StoreError,
) -> JournalError {
    match error {
        StoreError::NotFound { .. } => match locations.first() {
            Some((_, meta, loc)) => JournalError::EntryUnavailable {
                session,
                entry: meta.id,
                line: loc.line(),
                why: ReloadCause::Missing,
            },
            None => JournalError::Store(StoreError::NotFound { session }),
        },
        StoreError::RangeOutOfBounds { offset, len, .. } => match locations
            .iter()
            .find(|(_, _, loc)| loc.offset() == offset && loc.len() == len)
            .or_else(|| locations.first())
        {
            Some((_, meta, loc)) => JournalError::EntryUnavailable {
                session,
                entry: meta.id,
                line: loc.line(),
                why: ReloadCause::Missing,
            },
            None => JournalError::Store(error),
        },
        other @ (StoreError::Exists { .. }
        | StoreError::Locked { .. }
        | StoreError::HeldHere { .. }
        | StoreError::BadLength { .. }
        | StoreError::FirstLineTooLong { .. }
        | StoreError::Io { .. }
        | StoreError::BadFacts { .. }
        | StoreError::ImageUnavailable { .. }
        | StoreError::NoRuntime
        | StoreError::ShutDown { .. }) => JournalError::Store(other),
    }
}

/// Reloads and verifies a set of shed `(slot_index, meta, location)` entries in one `store.read_ranges` call.
#[inline(never)]
fn reload_locations(
    store: &dyn Store,
    session: SessionId,
    locations: Vec<(usize, EntryMeta, EntryLocation)>,
) -> BoxFuture<'_, Result<ReloadedEntries, JournalError>> {
    Box::pin(async move {
        if locations.is_empty() {
            return Ok(Vec::new());
        }
        let ranges: Vec<ByteRange> = locations.iter().map(|(_, _, loc)| loc.range()).collect();
        let chunks = store
            .read_ranges(&session, &ranges)
            .await
            .map_err(|error| map_range_error(session, &locations, error))?;
        verify_reloaded_chunks(session, &locations, &chunks)
    })
}

/// Reloads and verifies any shed slots among `indices` from `store`.
pub(crate) fn reload_slots<'a>(
    store: &'a dyn Store,
    session: SessionId,
    tree: &'a Tree,
    indices: &[usize],
) -> BoxFuture<'a, Result<ReloadedEntries, JournalError>> {
    let locations = tree.shed_locations(indices);
    reload_locations(store, session, locations)
}

/// Reloads every shed slot of `tree` from `store` in place (0 store calls and 0 clones if already hydrated).
#[inline(never)]
pub(crate) fn hydrate_tree_in_place<'a>(
    store: &'a dyn Store,
    session: SessionId,
    tree: &'a mut Tree,
) -> BoxFuture<'a, Result<(), JournalError>> {
    Box::pin(async move {
        if tree.is_hydrated() {
            return Ok(());
        }
        let locations = tree.all_shed_locations();
        let reloaded = reload_locations(store, session, locations).await?;
        tree.install_reloaded(reloaded);
        Ok(())
    })
}

/// Clones `tree` and reloads every shed slot from `store` (0 store calls if `tree` is already hydrated).
#[inline(never)]
pub(crate) fn hydrate_tree<'a>(
    store: &'a dyn Store,
    session: SessionId,
    tree: &'a Tree,
) -> BoxFuture<'a, Result<Tree, JournalError>> {
    Box::pin(async move {
        if tree.is_hydrated() {
            return Ok(tree.clone());
        }
        let locations = tree.all_shed_locations();
        let reloaded = reload_locations(store, session, locations).await?;
        let mut hydrated = tree.clone();
        hydrated.install_reloaded(reloaded);
        Ok(hydrated)
    })
}

/// Loads `target`'s live projection window from `tree` and `store`, returning the materialized [`ActiveWindow`] and any
/// newly reloaded `(slot_index, Arc<Entry>)` entries.
#[inline(never)]
pub(crate) fn load_window<'a>(
    store: &'a dyn Store,
    session: SessionId,
    tree: &'a Tree,
    target: EntryId,
) -> BoxFuture<'a, Result<LoadedWindow, JournalError>> {
    Box::pin(async move {
        let Some(slots) = tree.window_slots(target) else {
            return Ok(None);
        };
        let live = slots.live_slots();
        let reloaded = reload_slots(store, session, tree, &live).await?;
        let Some(window) = tree.materialize_window_with(&slots, &reloaded) else {
            return Ok(None);
        };
        Ok(Some((window, reloaded)))
    })
}

/// Evaluates guarantee-1 [`OpenCalls`] across `window`'s projection order.
fn open_calls_for_window(window: &ActiveWindow) -> Result<OpenCalls, ProjectionError> {
    let mut calls = OpenCalls::default();
    match window {
        ActiveWindow::Full(entries) => {
            for entry in entries {
                calls.observe(entry)?;
            }
        }
        ActiveWindow::Compacted { entries, tail, .. } => {
            let c = entries
                .iter()
                .rposition(|entry| {
                    matches!(
                        &entry.body,
                        EntryBody::Header(header) if matches!(header.why, Why::Compaction(_))
                    )
                })
                .unwrap_or(*tail);
            for entry in entries.get(..*tail).unwrap_or_default() {
                calls.observe(entry)?;
            }
            if let Some(summary) = entries.get(c) {
                calls.observe(summary)?;
            }
            for entry in entries
                .get(*tail..c)
                .unwrap_or_default()
                .iter()
                .chain(entries.get(c + 1..).unwrap_or_default())
            {
                calls.observe(entry)?;
            }
        }
    }
    Ok(calls)
}

/// The part of `bytes` up to and including its last newline: every whole line.
fn whole_lines(bytes: &[u8]) -> &[u8] {
    let whole = memchr::memrchr(b'\n', bytes).map_or(0, |at| at + 1);
    bytes.get(..whole).unwrap_or_default()
}

/// Whether a journal replay records per-line byte locations and SHA-256 hashes for later shedding.
#[derive(Clone, Copy)]
enum ReplayBacking {
    /// Active journal session (`Journal::open`): records `EntryLocation` so inactive bodies can be shed and reloaded.
    Backed,
    /// Detached read-only view (`Journal::view` / `Journal::peek`): skips SHA-256 hashing since no reload can occur.
    Unbacked,
}

/// Replays whole lines (each ending in a newline) into a tree. An empty line is not an entry and fails as one.
fn replay(lines: &[u8], session: SessionId, backing: ReplayBacking) -> Result<Tree, JournalError> {
    if !lines.ends_with(b"\n") {
        return Err(JournalError::Empty { session });
    }
    let line_count = memchr::memchr_iter(b'\n', lines).count();
    let mut buf = FieldBuf::new();
    let mut offset = 0_usize;
    let mut number = 1_u64;
    let mut tree: Option<Tree> = None;
    for nl in memchr::memchr_iter(b'\n', lines) {
        let raw_end = nl.saturating_add(1);
        let content = lines.get(offset..nl).unwrap_or_default();
        let entry = Arc::new(Entry::from_line_in(content, number, &mut buf)?);
        let location = match backing {
            ReplayBacking::Backed => {
                let raw_line = lines.get(offset..raw_end).unwrap_or_default();
                EntryLocation::of_line(number, Bytes::of_len(offset), raw_line)
            }
            ReplayBacking::Unbacked => None,
        };
        match &mut tree {
            None => tree = Some(Tree::new_backed_with_capacity(entry, location, line_count)?),
            Some(existing) => existing.push_backed(entry, location)?,
        }
        offset = raw_end;
        number = number.saturating_add(1);
    }
    tree.ok_or(JournalError::Empty { session })
}

/// Reads, cuts a torn last line, replays and answers the active path's unanswered calls (design §3.3).
async fn load(
    store: &dyn Store,
    session: SessionId,
    clock: &dyn Clock,
    ids: &dyn Ids,
) -> Result<Loaded, JournalError> {
    let bytes = store.read(&session).await?;
    let whole = whole_lines(&bytes);
    let mut repair = Repair {
        cut: Bytes::of_len(bytes.len() - whole.len()),
        calls: Vec::new(),
        blobs_removed: 0,
    };
    if repair.cut != Bytes::new(0) {
        store.truncate(&session, Bytes::of_len(whole.len())).await?;
    }
    let mut tree = replay(whole, session, ReplayBacking::Backed)?;

    let mut calls = OpenCalls::default();
    for entry in tree.path() {
        calls.observe(&entry)?;
    }
    let mut lines = Vec::new();
    if let Some(assistant) = calls.assistant() {
        let waiting: Vec<CallId> = calls.waiting().iter().cloned().collect();
        for call in waiting {
            let result = if tree.started(assistant, &call) {
                ToolResult::Interrupted
            } else {
                ToolResult::NotRun
            };
            let entry = Entry {
                id: ids.entry(),
                parent: Some(tree.active_entry()),
                at: clock.now(),
                body: EntryBody::Tool(ToolEntry {
                    call: call.clone(),
                    result: result.clone(),
                }),
            };
            let start = lines.len();
            let offset = Bytes::of_len(whole.len().saturating_add(start));
            entry.write_line(&mut lines)?;
            let raw_line = lines.get(start..).unwrap_or_default();
            let line_num = u64::try_from(tree.len())
                .unwrap_or(u64::MAX)
                .saturating_add(1);
            let location = EntryLocation::of_line(line_num, offset, raw_line);
            calls.observe(&entry)?;
            tree.push_backed(Arc::new(entry), location)?;
            repair.calls.push(RepairedCall { call, result });
        }
        store.append(&session, &lines, Durability::Synced).await?;
    }
    Ok(Loaded {
        len: Bytes::of_len(whole.len() + lines.len()),
        tree,
        calls,
        repair,
    })
}

/// The blobs the request `entries` render needs, once each, newest first, with the size each line records.
fn wanted_blobs(entries: &[Arc<Entry>]) -> Vec<(BlobHash, Bytes)> {
    let mut wanted: Vec<(BlobHash, Bytes)> = Vec::new();
    for (hash, bytes) in images_named_by(entries).into_iter().rev() {
        if wanted.iter().all(|(seen, _)| *seen != hash) {
            wanted.push((hash, bytes));
        }
    }
    wanted
}

#[cfg(test)]
mod tests;
