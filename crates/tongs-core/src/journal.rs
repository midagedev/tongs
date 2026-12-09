//! The journal (design §3.3): a session's append-only file of entries, the source of truth, opened under its lock.
//!
//! # Writes
//!
//! An entry is one append of one line. Some kinds are always synced (`started`, `head`, `policy`); for the rest the
//! caller names the durability, and the run asks for a sync where the design's list does (an `assistant` entry with
//! an effectful call, the `tool` entry of an effectful call, a run's last entry). Other appends become durable at the
//! next sync: one sync a text turn, three more for each effectful call.
//!
//! # Repair
//!
//! At [`Journal::open`], and at [`Journal::settle`] after a write that did not finish (a dropped future, a store
//! error):
//!
//! 1. a last line without its newline is cut, the only write that is not an append, and idempotent;
//! 2. each call on the active path with no `tool` entry gets one, synced: `interrupted` if a `started` entry names
//!    the call (and its assistant entry), else `not_run`;
//! 3. a path that ends in a `user` or `tool` entry stays so, for the run to resume.
//!
//! A line that is whole but not an entry is not repaired: it fails by name, since cutting it could cut history.

use std::sync::Arc;

use crate::clock::Clock;
use crate::engine::CallId;
use crate::entry::{Class, Entry, EntryBody, FormatError, Kind, ToolEntry, ToolResult};
use crate::ids::{EntryId, Ids, SessionId};
use crate::projection::{OpenCalls, ProjectionError};
use crate::store::{Durability, Store, StoreError, StoreLock};
use crate::tree::{Tree, TreeError};
use crate::units::Bytes;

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
}

/// What a repair did (design §3.3), for the `journal_repaired` event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Repair {
    /// The bytes of a torn last line that were cut; zero when the journal ended whole.
    pub cut: Bytes,
    /// The calls answered by the repair, in call order.
    pub calls: Vec<RepairedCall>,
}

impl Repair {
    /// Whether the repair changed nothing.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.cut == Bytes::new(0) && self.calls.is_empty()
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
    /// The entries, as written.
    tree: Tree,
    /// The bytes of whole lines on the store.
    len: Bytes,
    /// The active path's calls still waiting for their `tool` entries.
    calls: OpenCalls,
    /// Set while a write is in flight and left set when it does not finish.
    unsettled: bool,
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
            .field("entries", &self.tree.entries().len())
            .field("len", &self.len)
            .field("unsettled", &self.unsettled)
            .finish_non_exhaustive()
    }
}

/// The durability a kind always gets, whatever the caller asked (design §3.3: every `started`, `head` and `policy`).
const fn floor(kind: Kind) -> Durability {
    match kind {
        Kind::Started | Kind::Head | Kind::Policy => Durability::Synced,
        Kind::Header
        | Kind::User
        | Kind::Assistant
        | Kind::Tool
        | Kind::Partial
        | Kind::Refused
        | Kind::Fact => Durability::Written,
    }
}

impl Journal {
    /// Makes session `session` with `root` (its first `header`) as the journal's one line, and takes its lock.
    ///
    /// # Errors
    ///
    /// [`JournalError::Tree`] when `root` is not a header without a parent; [`JournalError::Store`] when the store
    /// refuses ([`StoreError::Exists`] for a taken id).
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
        let tree = Tree::new(Arc::clone(&root))?;
        let mut line = Vec::new();
        root.write_line(&mut line)?;
        store.create(&session, &line).await?;
        let lock = store.lock(&session).await?;
        Ok(Self {
            store,
            session,
            _lock: lock,
            tree,
            len: Bytes::of_len(line.len()),
            calls: OpenCalls::default(),
            unsettled: false,
        })
    }

    /// Takes session `session`'s lock, reads its journal and repairs it.
    ///
    /// # Errors
    ///
    /// [`JournalError::Store`] ([`StoreError::Locked`] while another client has it open, [`StoreError::NotFound`]);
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
        let lock = store.lock(&session).await?;
        let loaded = load(store.as_ref(), session, clock, ids).await?;
        let journal = Self {
            store,
            session,
            _lock: lock,
            tree: loaded.tree,
            len: loaded.len,
            calls: loaded.calls,
            unsettled: false,
        };
        Ok((journal, loaded.repair))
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
        Ok((replay(whole, session)?, pending))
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
        if self.unsettled {
            return Err(JournalError::Unsettled {
                session: self.session,
            });
        }
        self.tree.check(&entry)?;
        let calls = self.calls_with(&entry)?;
        let mut line = Vec::with_capacity(512);
        entry.write_line(&mut line)?;
        let durability = durability.max(floor(entry.kind()));

        self.unsettled = true;
        self.store.append(&self.session, &line, durability).await?;
        self.unsettled = false;

        let entry = Arc::new(entry);
        self.tree.push(Arc::clone(&entry))?;
        self.calls = calls;
        self.len = self
            .len
            .checked_add(Bytes::of_len(line.len()))
            .unwrap_or(Bytes::new(u64::MAX));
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
        self.unsettled = true;
        let loaded = load(self.store.as_ref(), self.session, clock, ids).await?;
        self.tree = loaded.tree;
        self.len = loaded.len;
        self.calls = loaded.calls;
        self.unsettled = false;
        Ok(loaded.repair)
    }

    /// Checks `entry` against guarantee 1 on the path it extends, and returns the active path's open calls once it
    /// is added: an entry on the active path takes the next step of its check; a path entry that starts a branch is
    /// checked along its own path and leaves the active head where it is; a `head` entry makes another path active,
    /// whose calls are counted again; any other entry changes nothing.
    ///
    /// A `head` entry is refused while calls on the active path wait for results: a repair answers only the active
    /// path's calls, so moving away first would leave a head whose path never becomes whole (design §3.3). With
    /// this rule every head but the active one is whole, and a repair keeps the active one so.
    fn calls_with(&self, entry: &Entry) -> Result<OpenCalls, JournalError> {
        let along = |to: EntryId| -> Result<OpenCalls, JournalError> {
            let mut calls = OpenCalls::default();
            for before in self.tree.path_to(to).unwrap_or_default() {
                calls.observe(&before)?;
            }
            Ok(calls)
        };
        if let EntryBody::Head(head) = &entry.body {
            if !self.calls.waiting().is_empty() {
                return Err(JournalError::Path(ProjectionError::CallsPending {
                    calls: self.calls.waiting().iter().cloned().collect(),
                }));
            }
            return along(head.to);
        }
        match (entry.kind().class(), entry.parent) {
            (Class::Path, Some(parent)) if parent == self.tree.active_entry() => {
                let mut calls = self.calls.clone();
                calls.observe(entry)?;
                Ok(calls)
            }
            (Class::Path, Some(parent)) => {
                along(parent)?.observe(entry)?;
                Ok(self.calls.clone())
            }
            (Class::Path | Class::OffPath | Class::Side, _) => Ok(self.calls.clone()),
        }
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
        self.unsettled
    }
}

/// The part of `bytes` up to and including its last newline: every whole line.
fn whole_lines(bytes: &[u8]) -> &[u8] {
    let whole = bytes
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |at| at + 1);
    bytes.get(..whole).unwrap_or_default()
}

/// Replays whole lines (each ending in a newline) into a tree. An empty line is not an entry and fails as one.
fn replay(lines: &[u8], session: SessionId) -> Result<Tree, JournalError> {
    let Some(lines) = lines.strip_suffix(b"\n") else {
        return Err(JournalError::Empty { session });
    };
    let mut numbered = lines.split(|&byte| byte == b'\n').zip(1u64..);
    let Some((first, _)) = numbered.next() else {
        return Err(JournalError::Empty { session });
    };
    let mut tree = Tree::new(Arc::new(Entry::from_line(first, 1)?))?;
    for (line, number) in numbered {
        tree.push(Arc::new(Entry::from_line(line, number)?))?;
    }
    Ok(tree)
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
    };
    if repair.cut != Bytes::new(0) {
        store.truncate(&session, Bytes::of_len(whole.len())).await?;
    }
    let mut tree = replay(whole, session)?;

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
            entry.write_line(&mut lines)?;
            calls.observe(&entry)?;
            tree.push(Arc::new(entry))?;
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
