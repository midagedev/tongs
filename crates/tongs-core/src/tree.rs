//! The tree (design §3.1, §3.3): a journal's entries linked by parent, and its heads.
//!
//! Heads are entries (D1, D10): replaying the journal, a `head` entry sets its head and makes it active; a path entry
//! whose parent is the active head's entry advances the active head to itself; nothing else moves a head. A session
//! starts with `main` active at its first `header`, the tree's root. There is no heads file.
//!
//! [`Tree::push`] checks each entry against the rules below before it applies it, so a replayed journal that breaks
//! one fails by name at its line, and an append that would break one is refused before it is written.
//!
//! - the first entry is a `header` with no parent; every later one has a parent, written before it;
//! - ids do not repeat;
//! - every parent is a path entry (paths run through path entries only);
//! - a side entry hangs off the active head's entry;
//! - a `head` entry names a path entry.
//!
//! Entries backed by a journal may have their bodies shed from memory once they leave the active path's live
//! projection window (entries before the last compaction's kept tail, and entries only on other branches): the tree
//! retains only each slot's identity, parent link, kind, compact path metadata, and verified journal location
//! ([`EntryLocation`]), and the journal reloads bodies on demand.
//!
//! A branch and a switch (design §6.1) are each one `head` entry: a branch names a new head at any path entry where the
//! conversation stands whole ([`Tree::is_branch_point`]); a switch names an existing head at its entry. Neither
//! rewrites a byte. The journal refuses a `head` entry while calls on the active path wait (a repair answers only the
//! active path's calls), so every head but the active one is whole, and a repair keeps the active one so.
//! [`TreeView`] is the tree for a person: each path entry with its label, turn, waiting calls and token count, the
//! heads, and the resume card ([`SessionCard`]).

mod view;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::num::NonZeroU32;
use std::sync::Arc;

use ring::digest::{SHA256, digest};

use crate::engine::{CallId, EngineId};
use crate::entry::{
    Class, EngineEntry, Entry, EntryBody, Folder, HeadName, Kind, NoteKind, Origin, PolicyEvent,
    Why,
};
use crate::hooks::HookEvent;
use crate::ids::EntryId;
use crate::image::{BlobHash, ImageSource};
use crate::inbox::{Ledger as InboxLedger, Offset as InboxOffset};
use crate::outcome::Verdict;
use crate::run::requests::Tally;
use crate::store::ByteRange;
use crate::tools::Recorded;
use crate::units::{Bytes, UnixMillis};
use crate::wire::{ReasoningRule, RequestFields};

pub(crate) use view::opens_turn;
pub use view::{Calls, HeadView, Listed, Node, SessionCard, TreeView, title_of};

/// Bit flags kept inline on every tree slot so window selection and targeted reloads need no entry bodies.
pub(crate) const FLAG_OPENS_TURN: u8 = 1 << 0;
/// Entry is a `note` whose kind precedes a prompt (`NoteKind::precedes_prompt`).
pub(crate) const FLAG_PRECEDES_PROMPT: u8 = 1 << 1;
/// Entry is a `policy` entry recording an "always" approval grant.
pub(crate) const FLAG_POLICY_ALWAYS: u8 = 1 << 2;
/// Entry affects the active path's todo list (`todo` call/result, todo note, `todo` side entry, compaction header).
pub(crate) const FLAG_TODO_RELEVANT: u8 = 1 << 3;
/// Entry affects the active path's stop-check record (file/shell/MCP call/result, check note, person message).
pub(crate) const FLAG_CHECK_RELEVANT: u8 = 1 << 4;
/// The path through this entry breaks guarantee 1 (unanswered call before non-tool, or unexpected tool call).
pub(crate) const FLAG_PATH_INVALID: u8 = 1 << 5;
/// Packed [`Tally::reasoning_after_user`] bit on this path entry.
const FLAG_REASONING_AFTER_USER: u8 = 1 << 6;
/// Packed [`ReasoningRule::Drop`] bit on this path entry (unset means [`ReasoningRule::Send`]).
const FLAG_REASONING_DROP: u8 = 1 << 7;

/// First 128 bits of the SHA-256 of a journal line's raw bytes (including its trailing newline), used to detect any
/// in-place edit, shift, or corruption when reloading a shed entry from disk.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineHash([u8; 16]);

impl LineHash {
    /// Computes the digest of `raw_line` (the exact journal line bytes, trailing newline included).
    #[must_use]
    pub fn of(raw_line: &[u8]) -> Self {
        let full = digest(&SHA256, raw_line);
        let mut prefix = [0_u8; 16];
        if let Some(head) = full.as_ref().get(..16) {
            prefix.copy_from_slice(head);
        }
        Self(prefix)
    }
}

impl fmt::Debug for LineHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LineHash(")?;
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        f.write_str(")")
    }
}

/// Where a backed entry's line lives in the session's journal file, with its content hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryLocation {
    /// Byte offset from the start of the journal.
    offset: u64,
    /// Byte length of the line (including its trailing newline).
    len: u32,
    /// 1-based journal line number.
    line: NonZeroU32,
    /// Digest of the raw line bytes (including trailing newline).
    hash: LineHash,
}

impl EntryLocation {
    /// Builds a location for line `line` at `offset` of `raw_line` bytes; returns `None` if `line` is 0 or exceeds
    /// `u32::MAX`, or `raw_line` is longer than `u32::MAX` (such an entry stays resident and is never shed).
    #[must_use]
    pub fn of_line(line: u64, offset: Bytes, raw_line: &[u8]) -> Option<Self> {
        let line = u32::try_from(line).ok().and_then(NonZeroU32::new)?;
        let len = u32::try_from(raw_line.len()).ok()?;
        Some(Self {
            offset: offset.get(),
            len,
            line,
            hash: LineHash::of(raw_line),
        })
    }

    /// 1-based line number in the journal.
    #[must_use]
    pub const fn line(self) -> u64 {
        self.line.get() as u64
    }

    /// Byte offset from the start of the journal.
    #[must_use]
    pub const fn offset(self) -> Bytes {
        Bytes::new(self.offset)
    }

    /// Byte length of the line, trailing newline included.
    #[must_use]
    pub const fn len(self) -> Bytes {
        Bytes::new(self.len as u64)
    }

    /// Whether the line has zero bytes (never true for a valid journal line).
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    /// The byte range to request from a [`crate::store::Store`].
    #[must_use]
    pub const fn range(self) -> ByteRange {
        ByteRange {
            offset: self.offset(),
            len: self.len(),
        }
    }

    /// The recorded SHA-256 prefix of the raw line bytes.
    #[must_use]
    pub const fn hash(self) -> LineHash {
        self.hash
    }
}

/// Lightweight identity and linkage of one entry in a [`Tree`], available whether its body is resident or shed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryMeta {
    /// The entry's id.
    pub id: EntryId,
    /// Its parent id (`None` only for the root header).
    pub parent: Option<EntryId>,
    /// When it was written.
    pub at: UnixMillis,
    /// Its kind.
    pub kind: Kind,
    /// Where its raw line lives in the journal, when backed by one.
    pub location: Option<EntryLocation>,
}

/// One entry in a [`Tree`]: either its full [`Entry`] is resident in memory, or its body was shed to the journal.
#[derive(Clone, Copy, Debug)]
pub enum EntryRef<'a> {
    /// Full entry held in memory.
    Resident(&'a Arc<Entry>),
    /// Body shed from memory; reload from the journal using its [`EntryMeta::location`].
    Shed(EntryMeta),
}

impl<'a> EntryRef<'a> {
    /// The entry's id, resident or shed.
    #[must_use]
    pub fn id(&self) -> EntryId {
        match self {
            Self::Resident(entry) => entry.id,
            Self::Shed(meta) => meta.id,
        }
    }

    /// The entry's kind, resident or shed.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::Resident(entry) => entry.kind(),
            Self::Shed(meta) => meta.kind,
        }
    }

    /// The resident entry, or `None` when shed.
    #[must_use]
    pub const fn as_resident(&self) -> Option<&'a Arc<Entry>> {
        match self {
            Self::Resident(entry) => Some(entry),
            Self::Shed(_) => None,
        }
    }
}

/// Whether a slot's body is held in memory or shed to the journal.
///
/// Packs `Option<Arc<Entry>>` (8 B, `NonNull` niche) beside `Option<EntryLocation>` (32 B, `NonZeroU32` niche) in
/// **40 bytes** (saving 8 B per slot vs a 3-variant enum's 48 B), while keeping its fields private and only
/// constructible through [`Body::unbacked`], [`Body::resident`] and [`Body::shed`] so `(None, None)` is unrepresentable
/// (R40).
#[derive(Clone, Debug)]
struct Body {
    entry: Option<Arc<Entry>>,
    location: Option<EntryLocation>,
}

impl Body {
    const fn unbacked(entry: Arc<Entry>) -> Self {
        Self {
            entry: Some(entry),
            location: None,
        }
    }

    const fn resident(entry: Arc<Entry>, location: EntryLocation) -> Self {
        Self {
            entry: Some(entry),
            location: Some(location),
        }
    }

    const fn as_resident(&self) -> Option<&Arc<Entry>> {
        self.entry.as_ref()
    }

    const fn location(&self) -> Option<EntryLocation> {
        self.location
    }

    /// Location of a shed slot (`None` when the body is resident).
    const fn shed_location(&self) -> Option<EntryLocation> {
        match (&self.entry, self.location) {
            (None, Some(location)) => Some(location),
            _ => None,
        }
    }

    /// Whether the body is currently resident and backed by a journal location (eligible for shedding).
    const fn is_backed_resident(&self) -> bool {
        self.entry.is_some() && self.location.is_some()
    }

    /// Drops a resident backed body to shed, returning `true` if a body was shed.
    fn shed(&mut self) -> bool {
        if self.location.is_some() && self.entry.is_some() {
            self.entry = None;
            true
        } else {
            false
        }
    }

    /// Installs a reloaded body into a shed slot, returning `true` if the slot transitioned from shed to resident.
    fn hydrate(&mut self, entry: Arc<Entry>) -> bool {
        if self.location.is_some() && self.entry.is_none() {
            self.entry = Some(entry);
            true
        } else {
            false
        }
    }
}

/// Compact per-entry slot kept for the session's life (80 bytes inline, zero padding, zero heap allocations when shed).
#[derive(Clone, Debug)]
struct Slot {
    body: Body,
    id: EntryId,
    at: UnixMillis,
    /// `parent_index + 1` in `Tree::slots` (`None` only for the root header).
    parent: Option<NonZeroU32>,
    /// Turn number on the path at this entry.
    turn: u32,
    /// Prefix-floor `user` count at this path entry (`reasoning_after_user` and `ReasoningRule` live in `flags`).
    tally_users: u32,
    /// Calls waiting for a `tool` entry on the path at this entry (0 for non-path entries and branch points).
    waiting: u16,
    kind: Kind,
    flags: u8,
}

impl Slot {
    fn parent_index(&self) -> Option<usize> {
        self.parent
            .and_then(|idx| usize::try_from(idx.get() - 1).ok())
    }

    fn parent_id(&self, slots: &[Self]) -> Option<EntryId> {
        self.parent_index()
            .and_then(|idx| slots.get(idx))
            .map(|slot| slot.id)
    }

    fn meta(&self, slots: &[Self]) -> EntryMeta {
        EntryMeta {
            id: self.id,
            parent: self.parent_id(slots),
            at: self.at,
            kind: self.kind,
            location: self.body.location(),
        }
    }

    const fn tally(&self) -> Tally {
        let rule = if self.has_flag(FLAG_REASONING_DROP) {
            ReasoningRule::Drop
        } else {
            ReasoningRule::Send
        };
        Tally::from_parts(
            self.tally_users,
            self.has_flag(FLAG_REASONING_AFTER_USER),
            rule,
        )
    }

    const fn has_flag(&self, flag: u8) -> bool {
        (self.flags & flag) != 0
    }
}

/// Encodes `tally`'s two boolean bits into `flags`.
const fn pack_tally_flags(mut flags: u8, tally: Tally) -> u8 {
    if tally.reasoning_after_user {
        flags |= FLAG_REASONING_AFTER_USER;
    }
    match tally.rule() {
        ReasoningRule::Send => {}
        ReasoningRule::Drop => flags |= FLAG_REASONING_DROP,
    }
    flags
}

/// Slot indices making up the live projection window for a path ending at some target entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathWindowSlots {
    /// Full path slot indices from root to target.
    pub(crate) full: Vec<usize>,
    /// Present when the path has a valid compaction header whose `tail_start` lies on `full` before it.
    pub(crate) compacted: Option<CompactedSlots>,
}

/// The compacted live window inside a [`PathWindowSlots`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompactedSlots {
    /// Slot indices of the turn's opening (non-empty for a round compaction, empty for a turn compaction).
    pub(crate) opening: Vec<usize>,
    /// Index in `full` where `tail_start` sits; `full[tail_at..]` holds the kept tail, the compaction header, and all
    /// entries after it.
    pub(crate) tail_at: usize,
    /// Slot index of the last `Header` on `full[..tail_at]`, kept for `before_cut` if a later cut falls before the
    /// compaction header.
    pub(crate) header_before_tail: usize,
}

impl PathWindowSlots {
    /// Every slot index that must be resident to project this path (in path order, without duplicates).
    pub(crate) fn live_slots(&self) -> Vec<usize> {
        match &self.compacted {
            None => self.full.clone(),
            Some(c) => {
                let tail = self.full.get(c.tail_at..).unwrap_or_default();
                let mut slots = Vec::with_capacity(c.opening.len() + tail.len() + 1);
                if !c.opening.contains(&c.header_before_tail)
                    && !tail.contains(&c.header_before_tail)
                {
                    slots.push(c.header_before_tail);
                }
                slots.extend_from_slice(&c.opening);
                slots.extend_from_slice(tail);
                slots
            }
        }
    }
}

/// The resident entries of a path's live projection window, ready for [`crate::projection::Projection`].
#[derive(Clone, Debug)]
pub(crate) enum ActiveWindow {
    /// Uncompacted path: every entry from the root header to the tip.
    Full(Vec<Arc<Entry>>),
    /// Compacted path: `entries` holds `[opening..., tail_start.., compaction_header, after..]`, `tail` is the index
    /// of `tail_start` in `entries` (`opening.len()`), and `header_before_tail` is the last header before `tail_start`.
    Compacted {
        entries: Vec<Arc<Entry>>,
        tail: usize,
        header_before_tail: Arc<Entry>,
    },
}

impl ActiveWindow {
    /// The projected entries of this window (`Full` from root, or `Compacted` `[opening..., tail_start..]`).
    pub(crate) fn entries(&self) -> &[Arc<Entry>] {
        match self {
            Self::Full(entries) | Self::Compacted { entries, .. } => entries,
        }
    }
}

/// Session-level facts maintained incrementally on [`Tree`] so they remain O(1) and exact even when earlier entries
/// are shed.
#[derive(Clone, Debug)]
struct TreeFacts {
    /// Every blob hash named by any entry ever pushed (so `Journal::sweep_blobs` never deletes a shed entry's blob).
    image_hashes: BTreeSet<BlobHash>,
    /// Last `engine` entry in journal order.
    engine_entry: Option<EngineEntry>,
    /// Last `policy(mode)` record in journal order.
    recorded_mode: Recorded,
    /// Last `policy(start)` record in journal order.
    policy_start: Option<PolicyEvent>,
    /// Inbox attachment/read ledger across all branches.
    inbox_ledger: InboxLedger,
    /// Offset placed by the last inbox record or message note.
    last_inbox_offset: Option<InboxOffset>,
    /// First line of the first typed user entry, capped to label width.
    title: Option<String>,
    /// Work folder recorded on the root header.
    folder: Folder,
    /// Verdict of the last `assistant` entry in journal order.
    last_verdict: Option<Verdict>,
    /// Engine of the last request (`assistant`, `partial`, `refused`, `empty`) in journal order.
    last_request_engine: Option<EngineId>,
    /// Request fields of the last request in journal order.
    last_request_fields: Option<RequestFields>,
    /// Effectful calls marked `started` that have no `tool` entry yet.
    open_started: BTreeSet<(EntryId, CallId)>,
    /// Slot index of the most recent non-side entry (to keep a trailing cancelled `Partial` at tip resident for
    /// `carry_cut`).
    last_non_side: Option<usize>,
    /// Timestamp of the last entry in journal order.
    last_at: UnixMillis,
}

impl TreeFacts {
    fn from_root(root: &Entry) -> Self {
        let folder = match &root.body {
            EntryBody::Header(header) => header.folder.clone(),
            EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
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
            | EntryBody::Policy(_) => Folder::Unrecorded,
        };
        Self {
            image_hashes: BTreeSet::new(),
            engine_entry: None,
            recorded_mode: Recorded::Never,
            policy_start: None,
            inbox_ledger: InboxLedger::Unattached,
            last_inbox_offset: None,
            title: None,
            folder,
            last_verdict: None,
            last_request_engine: None,
            last_request_fields: None,
            open_started: BTreeSet::new(),
            last_non_side: Some(0),
            last_at: root.at,
        }
    }

    #[inline(never)]
    fn observe(&mut self, entry: &Entry, slot_index: usize, tool_owner: Option<EntryId>) {
        self.last_at = entry.at;
        if entry.kind().class() != Class::Side {
            self.last_non_side = Some(slot_index);
        }
        self.inbox_ledger.apply_entry(entry);
        if let Some(offset) = crate::inbox::offset_of(entry) {
            self.last_inbox_offset = Some(offset);
        }
        match &entry.body {
            EntryBody::User(user) => {
                if user.origin == Origin::Typed && self.title.is_none() {
                    self.title = Some(view::cap_first_line(&user.text));
                }
                if let Some(image) = &user.image {
                    self.image_hashes.insert(image.sha256);
                }
            }
            EntryBody::Assistant(assistant) => {
                self.last_verdict = Some(assistant.verdict.clone());
                self.last_request_engine = Some(assistant.request.engine.clone());
                self.last_request_fields = Some(assistant.request.fields.clone());
            }
            EntryBody::Partial(partial) => {
                self.last_request_engine = Some(partial.request.engine.clone());
                self.last_request_fields = Some(partial.request.fields.clone());
            }
            EntryBody::Refused(refused) => {
                self.last_request_engine = Some(refused.request.engine.clone());
                self.last_request_fields = Some(refused.request.fields.clone());
            }
            EntryBody::Empty(empty) => {
                self.last_request_engine = Some(empty.request.engine.clone());
                self.last_request_fields = Some(empty.request.fields.clone());
            }
            EntryBody::Tool(tool) => {
                for image in tool.result.images() {
                    self.image_hashes.insert(image.sha256);
                }
                if let Some(owner) = tool_owner {
                    self.open_started.remove(&(owner, tool.call.clone()));
                }
            }
            EntryBody::Started(mark) => {
                self.open_started.insert((mark.entry, mark.call.clone()));
            }
            EntryBody::Engine(engine) => {
                self.engine_entry = Some(engine.clone());
            }
            EntryBody::Policy(policy) => match &policy.event {
                PolicyEvent::Mode { mode } => self.recorded_mode = Recorded::Was(*mode),
                start @ PolicyEvent::Start { .. } => self.policy_start = Some(start.clone()),
                PolicyEvent::Always { .. } | PolicyEvent::GrantDir { .. } => {}
            },
            EntryBody::Header(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Head(_)
            | EntryBody::Fact(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_) => {}
        }
    }
}

/// An entry that breaks a rule of the tree, or a body read on an entry that was shed. `line` counts entries from 1,
/// which is the journal's line number.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TreeError {
    /// The first entry is not a `header` without a parent.
    #[error(
        "bad_root: line {line} is a {kind} with parent {parent:?}; a journal starts with a header that has none — \
             the journal is damaged; restore it from a copy"
    )]
    BadRoot {
        /// The line.
        line: u64,
        /// The first entry's kind.
        kind: Kind,
        /// The first entry's parent.
        parent: Option<EntryId>,
    },
    /// A later entry has no parent.
    #[error(
        "second_root: line {line} (entry {id}) has no parent; only the first entry is a root — the entry is not \
             part of this session"
    )]
    SecondRoot {
        /// The line.
        line: u64,
        /// The entry.
        id: EntryId,
    },
    /// An id seen before.
    #[error(
        "duplicate_id: line {line} repeats entry id {id} — the journal is damaged, or the id seat repeated"
    )]
    DuplicateId {
        /// The line.
        line: u64,
        /// The repeated id.
        id: EntryId,
    },
    /// A parent not written before the entry.
    #[error(
        "unknown_parent: line {line} (entry {id}) hangs off {parent}, which no earlier line holds — the \
             journal is damaged; restore it from a copy"
    )]
    UnknownParent {
        /// The line.
        line: u64,
        /// The entry.
        id: EntryId,
        /// Its parent.
        parent: EntryId,
    },
    /// A parent that is not a path entry.
    #[error(
        "parent_off_path: line {line} (entry {id}) hangs off {parent}, a {parent_kind}; entries hang off path \
             entries only — the journal is damaged; restore it from a copy"
    )]
    ParentOffPath {
        /// The line.
        line: u64,
        /// The entry.
        id: EntryId,
        /// Its parent.
        parent: EntryId,
        /// The parent's kind.
        parent_kind: Kind,
    },
    /// A side entry that does not hang off the active head's entry.
    #[error(
        "side_off_head: line {line} (a {kind}) hangs off {parent}, not the active head's entry {head} — the \
             journal is damaged; restore it from a copy"
    )]
    SideOffHead {
        /// The line.
        line: u64,
        /// The side entry's kind.
        kind: Kind,
        /// Its parent.
        parent: EntryId,
        /// The active head's entry when it was written.
        head: EntryId,
    },
    /// A `head` entry that names no path entry.
    #[error(
        "bad_head_target: line {line} moves head `{name}` to {to}, which is not a path entry before it — the \
             journal is damaged; restore it from a copy"
    )]
    BadHeadTarget {
        /// The line.
        line: u64,
        /// The head.
        name: HeadName,
        /// The entry named.
        to: EntryId,
    },
    /// A full-tree read asked for the body of an entry that has been shed from memory.
    #[error(
        "entry_shed: entry {entry} at line {line} has been shed from memory — reload it from the journal before reading its body"
    )]
    EntryShed {
        /// The shed entry's id.
        entry: EntryId,
        /// Its 1-based journal line number.
        line: u64,
    },
}

/// A journal's entries, linked by parent, with its heads. Entries that are resident are shared (`Arc`): the tree, a
/// projection and an event hold the same allocation. Entries outside the active projection window may be shed to their
/// compact slot metadata and journal location, and reloaded from the journal on demand.
#[derive(Clone, Debug)]
pub struct Tree {
    /// Every entry slot, in journal order.
    slots: Vec<Slot>,
    /// Each id's place in `slots` (lookups only, never iterated: R23). Stored as `u32` (20 B/entry vs 24 B with `usize`).
    index: HashMap<EntryId, u32>,
    /// Sparse `(compaction_header_slot, tail_start_slot)` links, sorted by header slot index (zero bytes per slot).
    compaction_tails: Vec<(u32, u32)>,
    /// Number of slots currently holding a resident `Arc<Entry>`.
    resident: usize,
    /// Each head's entry.
    heads: BTreeMap<HeadName, EntryId>,
    /// The head the next turn appends at.
    active: HeadName,
    /// The active head's entry, `heads[active]`, kept beside it so reading it cannot fail.
    tip: EntryId,
    /// Session-level facts maintained incrementally across shedding.
    facts: TreeFacts,
    /// The bytes of the images the entries name, as far as this process has them: not part of the journal, which
    /// holds the hashes only.
    images: ImageSource,
}

impl Tree {
    /// A tree of one entry, its root: a `header` with no parent; `main` is active there.
    ///
    /// # Errors
    ///
    /// [`TreeError::BadRoot`] for any other entry.
    pub fn new(root: Arc<Entry>) -> Result<Self, TreeError> {
        Self::new_with_location(root, None, 1)
    }

    /// [`Tree::new`] with the root header's verified journal location.
    ///
    /// # Errors
    ///
    /// [`TreeError::BadRoot`] for any other entry.
    pub(crate) fn new_backed(
        root: Arc<Entry>,
        location: Option<EntryLocation>,
    ) -> Result<Self, TreeError> {
        Self::new_with_location(root, location, 1)
    }

    /// [`Tree::new_backed`] pre-sized for `capacity` journal lines.
    ///
    /// # Errors
    ///
    /// [`TreeError::BadRoot`] for any other entry.
    pub(crate) fn new_backed_with_capacity(
        root: Arc<Entry>,
        location: Option<EntryLocation>,
        capacity: usize,
    ) -> Result<Self, TreeError> {
        Self::new_with_location(root, location, capacity)
    }

    fn new_with_location(
        root: Arc<Entry>,
        location: Option<EntryLocation>,
        capacity: usize,
    ) -> Result<Self, TreeError> {
        if root.kind() != Kind::Header || root.parent.is_some() {
            return Err(TreeError::BadRoot {
                line: 1,
                kind: root.kind(),
                parent: root.parent,
            });
        }
        let id = root.id;
        let at = root.at;
        let tally = Tally::default().after(&root);
        let facts = TreeFacts::from_root(&root);
        let body = match location {
            Some(location) => Body::resident(root, location),
            None => Body::unbacked(root),
        };
        let slot = Slot {
            body,
            id,
            at,
            parent: None,
            turn: 0,
            tally_users: tally.users,
            waiting: 0,
            kind: Kind::Header,
            flags: pack_tally_flags(0, tally),
        };
        let mut heads = BTreeMap::new();
        heads.insert(HeadName::main(), id);
        let cap = capacity.max(1);
        let mut index = HashMap::with_capacity(cap);
        index.insert(id, 0);
        let mut slots = Vec::with_capacity(cap);
        slots.push(slot);
        Ok(Self {
            index,
            compaction_tails: Vec::new(),
            resident: 1,
            tip: id,
            slots,
            heads,
            active: HeadName::main(),
            facts,
            images: ImageSource::new(),
        })
    }

    /// Checks `entry` against the tree's rules, as the next line.
    ///
    /// # Errors
    ///
    /// The [`TreeError`] of the first rule it breaks.
    pub fn check(&self, entry: &Entry) -> Result<(), TreeError> {
        let line = self.next_line();
        if self.index.contains_key(&entry.id) {
            return Err(TreeError::DuplicateId { line, id: entry.id });
        }
        let Some(parent) = entry.parent else {
            return Err(TreeError::SecondRoot { line, id: entry.id });
        };
        let Some(parent_slot) = self.slot_of(parent) else {
            return Err(TreeError::UnknownParent {
                line,
                id: entry.id,
                parent,
            });
        };
        if parent_slot.kind.class() != Class::Path {
            return Err(TreeError::ParentOffPath {
                line,
                id: entry.id,
                parent,
                parent_kind: parent_slot.kind,
            });
        }
        let head = self.active_entry();
        if entry.kind().class() == Class::Side && parent != head {
            return Err(TreeError::SideOffHead {
                line,
                kind: entry.kind(),
                parent,
                head,
            });
        }
        if let EntryBody::Head(move_to) = &entry.body {
            let on_path = self
                .slot_of(move_to.to)
                .is_some_and(|target| target.kind.class() == Class::Path);
            if !on_path {
                return Err(TreeError::BadHeadTarget {
                    line,
                    name: move_to.name.clone(),
                    to: move_to.to,
                });
            }
        }
        Ok(())
    }

    /// Checks `entry` and adds it: a `head` entry moves its head and makes it active; a path entry whose parent is
    /// the active head's entry advances the active head to itself.
    ///
    /// # Errors
    ///
    /// The [`TreeError`] of the first rule it breaks; the tree is then unchanged.
    pub fn push(&mut self, entry: Arc<Entry>) -> Result<(), TreeError> {
        self.push_with_location(entry, None)
    }

    /// [`Tree::push`] with the entry's verified journal location, enabling shedding and verified reload.
    ///
    /// # Errors
    ///
    /// The [`TreeError`] of the first rule it breaks; the tree is then unchanged.
    pub(crate) fn push_backed(
        &mut self,
        entry: Arc<Entry>,
        location: Option<EntryLocation>,
    ) -> Result<(), TreeError> {
        self.push_with_location(entry, location)
    }

    #[inline(never)]
    fn push_with_location(
        &mut self,
        entry: Arc<Entry>,
        location: Option<EntryLocation>,
    ) -> Result<(), TreeError> {
        self.check(&entry)?;
        let parent_idx = entry.parent.and_then(|parent| self.slot_index(parent));
        let parent_slot = parent_idx.and_then(|idx| self.slots.get(idx));
        let slot_idx = self.slots.len();
        let (owner_slot, tool_offset) = if entry.kind() == Kind::Tool {
            self.find_tool_owner(parent_idx)
        } else {
            (None, 0)
        };
        let owner_id = owner_slot.and_then(|idx| self.slots.get(idx)).map(|s| s.id);
        let (waiting, turn, tally, flags) =
            self.compute_slot_meta(&entry, parent_slot, owner_slot, tool_offset);
        if let EntryBody::Header(header) = &entry.body
            && let Why::Compaction(compaction) = &header.why
            && let Some(&tail_u32) = self.index.get(&compaction.tail_start)
            && let Ok(header_u32) = u32::try_from(slot_idx)
        {
            self.compaction_tails.push((header_u32, tail_u32));
        }

        if let EntryBody::Head(move_to) = &entry.body {
            self.heads.insert(move_to.name.clone(), move_to.to);
            self.active = move_to.name.clone();
            self.tip = move_to.to;
        } else if entry.kind().class() == Class::Path && entry.parent == Some(self.tip) {
            self.heads.insert(self.active.clone(), entry.id);
            self.tip = entry.id;
        }

        self.facts.observe(&entry, slot_idx, owner_id);
        let id = entry.id;
        let at = entry.at;
        let kind = entry.kind();
        let body = match location {
            Some(location) => Body::resident(entry, location),
            None => Body::unbacked(entry),
        };
        self.slots.push(Slot {
            body,
            id,
            at,
            parent: parent_idx.and_then(slot_nz),
            turn,
            tally_users: tally.users,
            waiting: u16::try_from(waiting).unwrap_or(u16::MAX),
            kind,
            flags: pack_tally_flags(flags, tally),
        });
        if let Ok(slot_u32) = u32::try_from(slot_idx) {
            self.index.insert(id, slot_u32);
        }
        self.resident = self.resident.saturating_add(1);
        Ok(())
    }

    /// Walks up `Tool` ancestors from `parent_idx` to find the owning `Assistant` slot and the 0-based tool index.
    fn find_tool_owner(&self, mut cursor: Option<usize>) -> (Option<usize>, usize) {
        let mut depth = 0_usize;
        while let Some(idx) = cursor {
            let Some(slot) = self.slots.get(idx) else {
                break;
            };
            match slot.kind {
                Kind::Tool => {
                    depth = depth.saturating_add(1);
                    cursor = slot.parent_index();
                }
                Kind::Assistant => return (Some(idx), depth),
                Kind::Header
                | Kind::User
                | Kind::Command
                | Kind::Cut
                | Kind::Note
                | Kind::Hook
                | Kind::Partial
                | Kind::Refused
                | Kind::Empty
                | Kind::Head
                | Kind::Started
                | Kind::Fact
                | Kind::Policy
                | Kind::Engine
                | Kind::Inbox
                | Kind::Todo
                | Kind::HookEffect => break,
            }
        }
        (None, depth)
    }

    /// Derives `(waiting, turn, tally, flags)` for `entry` hanging off `parent_slot`.
    #[inline(never)]
    fn compute_slot_meta(
        &self,
        entry: &Entry,
        parent_slot: Option<&Slot>,
        owner_slot: Option<usize>,
        tool_offset: usize,
    ) -> (u32, u32, Tally, u8) {
        let parent_waiting = parent_slot.map_or(0, |s| u32::from(s.waiting));
        let parent_turn = parent_slot.map_or(0, |s| s.turn);
        let parent_tally = parent_slot.map_or_else(Tally::default, Slot::tally);
        let parent_kind = parent_slot.map(|s| s.kind);
        let mut flags = 0_u8;

        if entry.kind().class() == Class::Path {
            if parent_slot.is_some_and(|s| s.has_flag(FLAG_PATH_INVALID)) {
                flags |= FLAG_PATH_INVALID;
            }
            if parent_waiting > 0 && !matches!(entry.body, EntryBody::Tool(_)) {
                flags |= FLAG_PATH_INVALID;
            }
        }

        let (waiting, turn, tally) = match &entry.body {
            EntryBody::Header(header) => {
                if matches!(header.why, Why::Compaction(_)) {
                    flags |= FLAG_TODO_RELEVANT;
                }
                (0, parent_turn, parent_tally.after(entry))
            }
            EntryBody::User(user) => {
                let opens = opens_turn(user.origin, parent_kind);
                if opens {
                    flags |= FLAG_OPENS_TURN;
                }
                if matches!(user.origin, Origin::Typed | Origin::Attachment) {
                    flags |= FLAG_CHECK_RELEVANT;
                }
                (
                    0,
                    parent_turn.saturating_add(u32::from(opens)),
                    parent_tally.after(entry),
                )
            }
            EntryBody::Assistant(assistant) => {
                if assistant
                    .answer
                    .calls
                    .iter()
                    .any(|call| call.name.as_str() == crate::todo::TOOL)
                {
                    flags |= FLAG_TODO_RELEVANT;
                }
                if assistant
                    .answer
                    .calls
                    .iter()
                    .any(|call| is_check_tool(call.name.as_str()))
                {
                    flags |= FLAG_CHECK_RELEVANT;
                }
                let calls = u32::try_from(assistant.answer.calls.len()).unwrap_or(u32::MAX);
                (calls, parent_turn, parent_tally.after(entry))
            }
            EntryBody::Tool(tool) => {
                flags |= self.tool_slot_flags(tool, parent_waiting, owner_slot, tool_offset);
                (
                    parent_waiting.saturating_sub(1),
                    parent_turn,
                    parent_tally.after(entry),
                )
            }
            EntryBody::Note(note) => {
                if note.note.precedes_prompt() {
                    flags |= FLAG_PRECEDES_PROMPT;
                }
                if note.note.is_todo() {
                    flags |= FLAG_TODO_RELEVANT;
                }
                if note.note == NoteKind::Check {
                    flags |= FLAG_CHECK_RELEVANT;
                }
                (0, parent_turn, parent_tally.after(entry))
            }
            EntryBody::Hook(hook) => {
                if matches!(hook.event, HookEvent::SessionStart | HookEvent::UserPrompt) {
                    flags |= FLAG_PRECEDES_PROMPT;
                }
                (0, parent_turn, parent_tally.after(entry))
            }
            EntryBody::Command(_) | EntryBody::Cut(_) => {
                (0, parent_turn, parent_tally.after(entry))
            }
            EntryBody::Policy(policy) => {
                if matches!(
                    policy.event,
                    PolicyEvent::Always { .. } | PolicyEvent::GrantDir { .. }
                ) {
                    flags |= FLAG_POLICY_ALWAYS;
                }
                (0, parent_turn, parent_tally)
            }
            EntryBody::Todo(_) => {
                flags |= FLAG_TODO_RELEVANT;
                (0, parent_turn, parent_tally)
            }
            EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::HookEffect(_) => (0, parent_turn, parent_tally),
        };
        (waiting, turn, tally, flags)
    }

    /// Derives slot flags for a `Tool` entry from its owning `Assistant` slot and call offset.
    fn tool_slot_flags(
        &self,
        tool: &crate::entry::ToolEntry,
        parent_waiting: u32,
        owner_slot: Option<usize>,
        tool_offset: usize,
    ) -> u8 {
        let mut flags = if parent_waiting == 0 {
            FLAG_PATH_INVALID
        } else {
            0
        };
        if let Some(owner) = owner_slot.and_then(|idx| self.slots.get(idx)) {
            if owner.has_flag(FLAG_TODO_RELEVANT) {
                flags |= FLAG_TODO_RELEVANT;
            }
            if owner.has_flag(FLAG_CHECK_RELEVANT) {
                flags |= FLAG_CHECK_RELEVANT;
            }
            if let Some(EntryBody::Assistant(assistant)) = owner.body.as_resident().map(|e| &e.body)
                && assistant
                    .answer
                    .calls
                    .get(tool_offset)
                    .is_none_or(|call| call.id != tool.call)
            {
                flags |= FLAG_PATH_INVALID;
            }
        } else {
            flags |= FLAG_PATH_INVALID;
        }
        if tool.result.check().is_some() {
            flags |= FLAG_CHECK_RELEVANT;
        }
        flags
    }

    /// Drops the bodies of every journal-backed entry outside the active path's live projection window (entries before
    /// the last compaction's kept tail, off-branch entries, and old side/off-path entries). A trailing cancelled
    /// `Partial` hanging off the active tip is kept resident so the next prompt can carry it. Returns how many entries
    /// were shed.
    #[inline(never)]
    pub fn shed_for_active(&mut self) -> usize {
        let Some(window) = self.window_slots(self.tip) else {
            return 0;
        };
        let mut keep = window.live_slots();
        if let Some(last_idx) = self.facts.last_non_side
            && let Some(slot) = self.slots.get(last_idx)
            && slot.kind == Kind::Partial
            && slot.parent_id(&self.slots) == Some(self.tip)
        {
            keep.push(last_idx);
        }
        crate::sort::ord(&mut keep);
        keep.dedup();
        let mut shed = 0_usize;
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if slot.body.is_backed_resident()
                && keep.binary_search(&idx).is_err()
                && slot.body.shed()
            {
                shed = shed.saturating_add(1);
                self.resident = self.resident.saturating_sub(1);
            }
        }
        shed
    }

    /// Installs reloaded entries into their shed slots.
    pub(crate) fn install_reloaded(&mut self, reloaded: Vec<(usize, Arc<Entry>)>) {
        for (idx, entry) in reloaded {
            if let Some(slot) = self.slots.get_mut(idx)
                && slot.body.hydrate(entry)
            {
                self.resident = self.resident.saturating_add(1);
            }
        }
    }

    /// Returns `(slot_index, meta, location)` for every slot in `indices` that is currently shed, in the order asked.
    pub(crate) fn shed_locations(
        &self,
        indices: &[usize],
    ) -> Vec<(usize, EntryMeta, EntryLocation)> {
        let mut out = Vec::new();
        for &idx in indices {
            if let Some(slot) = self.slots.get(idx)
                && let Some(location) = slot.body.shed_location()
            {
                out.push((idx, slot.meta(&self.slots), location));
            }
        }
        out
    }

    /// Returns `(slot_index, meta, location)` for every shed slot in the entire tree, in journal order.
    pub(crate) fn all_shed_locations(&self) -> Vec<(usize, EntryMeta, EntryLocation)> {
        let mut out = Vec::with_capacity(self.shed_len());
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(location) = slot.body.shed_location() {
                out.push((idx, slot.meta(&self.slots), location));
            }
        }
        out
    }

    /// The bytes of the images the entries name, for projecting a path ([`crate::projection::Projection::with_images`]).
    #[must_use]
    pub fn images(&self) -> &ImageSource {
        &self.images
    }

    /// The image bytes, to fill: the journal holds what it wrote and what its store read.
    pub(crate) fn images_mut(&mut self) -> &mut ImageSource {
        &mut self.images
    }

    /// Every image any entry of the tree names, as the journal records it, once each and in hash order: what the
    /// session's blob directory may hold, and a blob outside this is an orphan. Includes images named by shed entries.
    #[must_use]
    pub fn image_hashes(&self) -> Vec<BlobHash> {
        self.facts.image_hashes.iter().copied().collect()
    }

    /// The line number the next entry would have.
    fn next_line(&self) -> u64 {
        u64::try_from(self.slots.len()).map_or(u64::MAX, |n| n.saturating_add(1))
    }

    /// Total number of entries in the tree (resident and shed).
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether the tree holds no entry (always `false`, since a tree starts with its root header).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Number of entries whose full body is currently resident in memory.
    #[must_use]
    pub const fn resident_len(&self) -> usize {
        self.resident
    }

    /// Number of entries whose body has been shed to the journal.
    #[must_use]
    pub fn shed_len(&self) -> usize {
        self.slots.len().saturating_sub(self.resident)
    }

    /// Inline byte size of one slot retained in the tree's vector (for memory accounting).
    #[must_use]
    pub const fn slot_size() -> usize {
        std::mem::size_of::<Slot>()
    }

    /// Whether every entry in the tree is currently resident in memory.
    #[must_use]
    pub fn is_hydrated(&self) -> bool {
        self.shed_len() == 0
    }

    /// The root header's id (always available, even when shed).
    #[must_use]
    pub fn root_id(&self) -> EntryId {
        self.slots
            .first()
            .map_or(EntryId::from_bytes([0; 16]), |slot| slot.id)
    }

    /// Whether an entry with `id` exists in the tree (resident or shed).
    #[must_use]
    pub fn contains(&self, id: EntryId) -> bool {
        self.index.contains_key(&id)
    }

    /// The slot index of `id`.
    pub(crate) fn slot_index(&self, id: EntryId) -> Option<usize> {
        self.index.get(&id).and_then(|&at| usize::try_from(at).ok())
    }

    /// The entry id of slot `idx`.
    pub(crate) fn slot_id(&self, idx: usize) -> Option<EntryId> {
        self.slots.get(idx).map(|slot| slot.id)
    }

    /// 0-based depth of `target` along the path from root to `tip` (`None` if not on that path). Works after shedding.
    pub(crate) fn path_depth(&self, tip: EntryId, target: EntryId) -> Option<usize> {
        let target_slot = self.slot_index(target)?;
        let path = self.path_slot_indices(tip)?;
        path.iter().position(|&idx| idx == target_slot)
    }

    /// Internal lookup of a slot by id.
    fn slot_of(&self, id: EntryId) -> Option<&Slot> {
        self.slot_index(id).and_then(|at| self.slots.get(at))
    }

    /// Lightweight metadata of entry `id`, available whether resident or shed.
    #[must_use]
    pub fn meta(&self, id: EntryId) -> Option<EntryMeta> {
        self.slot_of(id).map(|slot| slot.meta(&self.slots))
    }

    /// The slot of entry `id`, distinguishing resident from shed.
    #[must_use]
    pub fn slot(&self, id: EntryId) -> Option<EntryRef<'_>> {
        self.slot_of(id).map(|slot| match slot.body.as_resident() {
            Some(entry) => EntryRef::Resident(entry),
            None => EntryRef::Shed(slot.meta(&self.slots)),
        })
    }

    /// Every slot in journal order, distinguishing resident entries from shed entries.
    #[must_use]
    pub fn slots(&self) -> impl ExactSizeIterator<Item = EntryRef<'_>> + DoubleEndedIterator {
        self.slots.iter().map(|slot| match slot.body.as_resident() {
            Some(entry) => EntryRef::Resident(entry),
            None => EntryRef::Shed(slot.meta(&self.slots)),
        })
    }

    /// Every entry currently resident in memory, in journal order.
    #[must_use]
    pub fn resident_entries(&self) -> impl DoubleEndedIterator<Item = &Arc<Entry>> {
        self.slots.iter().filter_map(|slot| slot.body.as_resident())
    }

    /// Every entry in journal order, failing with [`TreeError::EntryShed`] if any entry has been shed.
    ///
    /// # Errors
    ///
    /// [`TreeError::EntryShed`] naming the first shed entry.
    pub fn entries_all(&self) -> Result<Vec<Arc<Entry>>, TreeError> {
        let mut out = Vec::with_capacity(self.slots.len());
        for slot in &self.slots {
            if let Some(entry) = slot.body.as_resident() {
                out.push(Arc::clone(entry));
            } else {
                return Err(TreeError::EntryShed {
                    entry: slot.id,
                    line: slot.body.location().map_or(0, EntryLocation::line),
                });
            }
        }
        Ok(out)
    }

    /// The entry with this id, when its body is resident in memory.
    #[must_use]
    pub fn get(&self, id: EntryId) -> Option<&Arc<Entry>> {
        self.slot_of(id).and_then(|slot| slot.body.as_resident())
    }

    /// The last `engine` entry in journal order: the engine the chat left the session on, or `None` for a session
    /// that was never moved (its engine is then the one its start chose). O(1), exact even after shedding.
    #[must_use]
    pub fn engine_entry(&self) -> Option<&EngineEntry> {
        self.facts.engine_entry.as_ref()
    }

    /// Last recorded approval mode, O(1), exact even after shedding.
    pub(crate) const fn recorded_mode(&self) -> Recorded {
        self.facts.recorded_mode
    }

    /// Last `policy(start)` event, O(1), exact even after shedding.
    pub(crate) const fn policy_start(&self) -> Option<&PolicyEvent> {
        self.facts.policy_start.as_ref()
    }

    /// Session inbox ledger, O(1), exact even after shedding.
    pub(crate) const fn inbox_ledger(&self) -> &InboxLedger {
        &self.facts.inbox_ledger
    }

    /// Offset placed by the last inbox record or message note, O(1), exact even after shedding.
    pub(crate) const fn last_inbox_offset(&self) -> Option<InboxOffset> {
        self.facts.last_inbox_offset
    }

    /// Request fields of the last request in journal order, O(1), exact even after shedding.
    pub(crate) const fn last_request_fields(&self) -> Option<&RequestFields> {
        self.facts.last_request_fields.as_ref()
    }

    /// Session title (first line of first typed prompt), O(1).
    pub(crate) fn title(&self) -> &str {
        self.facts.title.as_deref().unwrap_or_default()
    }

    /// Work folder from the root header, O(1).
    pub(crate) const fn folder(&self) -> &Folder {
        &self.facts.folder
    }

    /// Last activity timestamp, O(1).
    pub(crate) const fn last_activity(&self) -> UnixMillis {
        self.facts.last_at
    }

    /// Last verdict in journal order, O(1).
    pub(crate) const fn last_verdict(&self) -> Option<&Verdict> {
        self.facts.last_verdict.as_ref()
    }

    /// Engine of the last request in journal order, O(1).
    pub(crate) const fn last_request_engine(&self) -> Option<&EngineId> {
        self.facts.last_request_engine.as_ref()
    }

    /// Whether any call marked `started` has no `tool` entry yet, O(1).
    pub(crate) fn has_unanswered_started(&self) -> bool {
        !self.facts.open_started.is_empty()
    }

    /// The last non-side entry, if it is resident (used by `Run::carry_cut`).
    pub(crate) fn last_non_side(&self) -> Option<&Arc<Entry>> {
        self.facts
            .last_non_side
            .and_then(|idx| self.slots.get(idx))
            .and_then(|slot| slot.body.as_resident())
    }

    /// Active path's prefix-floor tally at its tip, O(1).
    pub(crate) fn active_tally(&self) -> Tally {
        self.slot_of(self.tip)
            .map_or_else(Tally::default, Slot::tally)
    }

    /// Prefix-floor tally at entry `id`, O(1), exact even when shed.
    pub(crate) fn tally_at(&self, id: EntryId) -> Option<Tally> {
        self.slot_of(id).map(Slot::tally)
    }

    /// Active path's turn count at its tip, O(1).
    pub(crate) fn active_turns(&self) -> u32 {
        self.slot_of(self.tip).map_or(0, |slot| slot.turn)
    }

    /// Turn number of entry `id`, O(1), available whether resident or shed.
    #[must_use]
    pub fn turn_of(&self, id: EntryId) -> Option<u32> {
        self.slot_of(id).map(|slot| slot.turn)
    }

    /// 0-based index of path entry `id` among all `Class::Path` entries in journal order (`None` if unknown or not a
    /// path entry). Matches the index of `id` in [`TreeView::nodes`] even when earlier entries are shed.
    #[must_use]
    pub fn path_node_index(&self, id: EntryId) -> Option<usize> {
        let target = self.slot_index(id)?;
        if self.slots.get(target)?.kind.class() != Class::Path {
            return None;
        }
        let count = self
            .slots
            .get(..target)?
            .iter()
            .filter(|slot| slot.kind.class() == Class::Path)
            .count();
        Some(count)
    }

    /// The active path's last `Header` entry (always kept resident).
    pub(crate) fn active_header(&self) -> Option<&Arc<Entry>> {
        let mut cursor = self.slot_index(self.tip);
        while let Some(idx) = cursor {
            let slot = self.slots.get(idx)?;
            if slot.kind == Kind::Header {
                return slot.body.as_resident();
            }
            cursor = slot.parent_index();
        }
        None
    }

    /// The active head's name.
    #[must_use]
    pub fn active(&self) -> &HeadName {
        &self.active
    }

    /// The active head's entry: where the next path entry hangs.
    #[must_use]
    pub fn active_entry(&self) -> EntryId {
        self.tip
    }

    /// Each head and its entry, by name.
    pub fn heads(&self) -> impl Iterator<Item = (&HeadName, EntryId)> {
        self.heads.iter().map(|(name, &id)| (name, id))
    }

    /// Slot indices from root to `id` (`None` when `id` is unknown). Works even when entries are shed.
    pub(crate) fn path_slot_indices(&self, id: EntryId) -> Option<Vec<usize>> {
        let mut path = Vec::new();
        let mut next = Some(self.slot_index(id)?);
        while let Some(idx) = next {
            let slot = self.slots.get(idx)?;
            path.push(idx);
            next = slot.parent_index();
        }
        path.reverse();
        Some(path)
    }

    /// Entry ids from root to `id` (`None` when `id` is unknown). Works even when entries are shed.
    #[must_use]
    pub fn path_ids(&self, id: EntryId) -> Option<Vec<EntryId>> {
        let indices = self.path_slot_indices(id)?;
        indices
            .into_iter()
            .map(|idx| self.slots.get(idx).map(|s| s.id))
            .collect()
    }

    /// Compaction `tail_start` slot index for a compaction `Header` at `header_slot`, `None` for all other slots.
    fn compaction_tail_of(&self, header_slot: usize) -> Option<usize> {
        if self.compaction_tails.is_empty() {
            return None;
        }
        let key = u32::try_from(header_slot).ok()?;
        let pos = self
            .compaction_tails
            .binary_search_by_key(&key, |&(h, _)| h)
            .ok()?;
        let &(_, tail) = self.compaction_tails.get(pos)?;
        usize::try_from(tail).ok()
    }

    /// Computes the live projection window slot indices for the path ending at `target` using only slot metadata.
    #[inline(never)]
    pub(crate) fn window_slots(&self, target: EntryId) -> Option<PathWindowSlots> {
        let full = self.path_slot_indices(target)?;
        let compacted = if self.compaction_tails.is_empty() {
            None
        } else {
            full.iter()
                .enumerate()
                .rev()
                .find_map(|(c_pos, &slot_idx)| {
                    let tail_slot = self.compaction_tail_of(slot_idx)?;
                    let tail_at = full.get(..c_pos)?.iter().position(|&s| s == tail_slot)?;
                    let opening = self.opening_slots(&full, tail_at);
                    let header_before_tail = full
                        .get(..tail_at)?
                        .iter()
                        .rev()
                        .copied()
                        .find(|&s| {
                            self.slots
                                .get(s)
                                .is_some_and(|slot| slot.kind == Kind::Header)
                        })
                        .or_else(|| full.first().copied())?;
                    Some(CompactedSlots {
                        opening,
                        tail_at,
                        header_before_tail,
                    })
                })
        };
        Some(PathWindowSlots { full, compacted })
    }

    /// Computes the turn's opening slot indices for a round compaction whose `tail_start` sits at `full[tail_at]`
    /// (matching [`crate::compaction::opening`] using only slot flags and kinds).
    fn opening_slots(&self, full: &[usize], tail_at: usize) -> Vec<usize> {
        let Some(&tail_slot) = full.get(tail_at) else {
            return Vec::new();
        };
        if self
            .slots
            .get(tail_slot)
            .is_none_or(|slot| slot.kind != Kind::Assistant)
        {
            return Vec::new();
        }
        let before = full.get(..tail_at).unwrap_or_default();
        let Some(prompt_pos) = before.iter().rposition(|&s| {
            self.slots
                .get(s)
                .is_some_and(|slot| slot.has_flag(FLAG_OPENS_TURN))
        }) else {
            return Vec::new();
        };
        let mut start = prompt_pos;
        while start > 0
            && before
                .get(start - 1)
                .and_then(|&s| self.slots.get(s))
                .is_some_and(|slot| slot.has_flag(FLAG_PRECEDES_PROMPT))
        {
            start -= 1;
        }
        let end = before
            .get(start..tail_at)
            .and_then(|span| {
                span.iter().position(|&s| {
                    self.slots
                        .get(s)
                        .is_some_and(|slot| slot.kind == Kind::Assistant)
                })
            })
            .map_or(tail_at, |offset| start + offset);
        before.get(start..end).unwrap_or_default().to_vec()
    }

    /// Builds an [`ActiveWindow`] from `window`, resolving each slot from memory first or from `reloaded`.
    #[inline(never)]
    pub(crate) fn materialize_window_with(
        &self,
        window: &PathWindowSlots,
        reloaded: &[(usize, Arc<Entry>)],
    ) -> Option<ActiveWindow> {
        let sorted = reloaded.is_sorted_by(|a, b| a.0 < b.0);
        let resolve = |idx: usize| -> Option<Arc<Entry>> {
            if let Some(entry) = self.slots.get(idx).and_then(|slot| slot.body.as_resident()) {
                return Some(Arc::clone(entry));
            }
            if sorted {
                reloaded
                    .binary_search_by_key(&idx, |&(slot_idx, _)| slot_idx)
                    .ok()
                    .and_then(|pos| reloaded.get(pos))
                    .map(|(_, entry)| Arc::clone(entry))
            } else {
                reloaded
                    .iter()
                    .find(|(slot_idx, _)| *slot_idx == idx)
                    .map(|(_, entry)| Arc::clone(entry))
            }
        };
        match &window.compacted {
            None => {
                let entries: Option<Vec<Arc<Entry>>> =
                    window.full.iter().copied().map(resolve).collect();
                Some(ActiveWindow::Full(entries?))
            }
            Some(c) => {
                let tail_indices = window.full.get(c.tail_at..)?;
                let mut entries = Vec::with_capacity(c.opening.len() + tail_indices.len());
                for &idx in &c.opening {
                    entries.push(resolve(idx)?);
                }
                for &idx in tail_indices {
                    entries.push(resolve(idx)?);
                }
                let header_before_tail = resolve(c.header_before_tail)?;
                Some(ActiveWindow::Compacted {
                    entries,
                    tail: c.opening.len(),
                    header_before_tail,
                })
            }
        }
    }

    /// Resolves `indices` into `(slot_index, Arc<Entry>)` from resident slots or `reloaded`, preserving order.
    pub(crate) fn resolve_slots(
        &self,
        indices: &[usize],
        reloaded: &[(usize, Arc<Entry>)],
    ) -> Vec<(usize, Arc<Entry>)> {
        let mut out = Vec::with_capacity(indices.len());
        for &idx in indices {
            if let Some(entry) = self.slots.get(idx).and_then(|slot| slot.body.as_resident()) {
                out.push((idx, Arc::clone(entry)));
            } else if let Some((_, entry)) = reloaded.iter().find(|(slot_idx, _)| *slot_idx == idx)
            {
                out.push((idx, Arc::clone(entry)));
            }
        }
        out
    }

    /// The entries on the active path that the next request renders (`opening` + `tail_start..` when compacted, else
    /// the whole active path). All of these are kept resident by [`Tree::shed_for_active`].
    #[must_use]
    pub fn active_projected(&self) -> Vec<Arc<Entry>> {
        let Some(window) = self.window_slots(self.tip) else {
            return Vec::new();
        };
        let resident = |idx: usize| self.slots.get(idx)?.body.as_resident().map(Arc::clone);
        match &window.compacted {
            None => window.full.iter().copied().filter_map(resident).collect(),
            Some(c) => c
                .opening
                .iter()
                .chain(window.full.get(c.tail_at..).unwrap_or_default())
                .copied()
                .filter_map(resident)
                .collect(),
        }
    }

    /// Slot indices on or hanging off `path_slots` that match `flag`, in journal order.
    /// When `include_side` is `true`, side entries whose parent is in `path_slots` are included too.
    pub(crate) fn flagged_slots_for_path(
        &self,
        path_slots: &[usize],
        flag: u8,
        include_side: bool,
    ) -> Vec<usize> {
        let mut on_path = vec![false; self.slots.len()];
        for &idx in path_slots {
            if let Some(mark) = on_path.get_mut(idx) {
                *mark = true;
            }
        }
        let mut out = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if !slot.has_flag(flag) {
                continue;
            }
            let keep = match slot.kind.class() {
                Class::Path => on_path.get(idx).copied().unwrap_or(false),
                Class::Side if include_side => slot
                    .parent_index()
                    .and_then(|parent| on_path.get(parent).copied())
                    .unwrap_or(false),
                Class::Side | Class::OffPath => false,
            };
            if keep {
                out.push(idx);
            }
        }
        out
    }

    /// The path from the root to the active head's entry, root first. Returns an empty vector if any ancestor on the
    /// active path has been shed; use [`Tree::active_projected`] for the live projection window or hydrate via the
    /// journal first.
    #[must_use]
    pub fn path(&self) -> Vec<Arc<Entry>> {
        self.path_to(self.active_entry()).unwrap_or_default()
    }

    /// The path from the root to `id`, root first; `None` when no entry has that id or any entry on the path is shed.
    #[must_use]
    pub fn path_to(&self, id: EntryId) -> Option<Vec<Arc<Entry>>> {
        let indices = self.path_slot_indices(id)?;
        let mut path = Vec::with_capacity(indices.len());
        for idx in indices {
            let entry = self.slots.get(idx)?.body.as_resident()?;
            path.push(Arc::clone(entry));
        }
        Some(path)
    }

    /// Whether a `started` entry marks call `call` of the assistant entry `entry` (design §6.2).
    #[must_use]
    pub fn started(&self, entry: EntryId, call: &CallId) -> bool {
        if self.facts.open_started.contains(&(entry, call.clone())) {
            return true;
        }
        self.resident_entries().any(|written| {
            matches!(&written.body, EntryBody::Started(mark) if mark.entry == entry && mark.call == *call)
        })
    }

    /// The entry head `name` names, when the tree has that head.
    #[must_use]
    pub fn head(&self, name: &HeadName) -> Option<EntryId> {
        self.heads.get(name).copied()
    }

    /// The path of head `name`, root first: what a request on that head projects (design §3.4); `None` when the tree
    /// has no such head or any entry on its path is shed.
    #[must_use]
    pub fn head_path(&self, name: &HeadName) -> Option<Vec<Arc<Entry>>> {
        self.path_to(self.head(name)?)
    }

    /// Whether `at` is a place to branch from (design §6.1): a path entry where the conversation stands whole, so no
    /// call on its path waits for a result. That is a `header`, a `user` entry, an `assistant` entry without calls, or
    /// the `tool` entry answering its turn's last call. `false` for an id the tree does not hold. O(1), works even
    /// when entries are shed.
    #[must_use]
    pub fn is_branch_point(&self, at: EntryId) -> bool {
        self.slot_of(at).is_some_and(|slot| {
            slot.kind.class() == Class::Path
                && slot.waiting == 0
                && !slot.has_flag(FLAG_PATH_INVALID)
        })
    }

    /// Where an edit of user entry `user` branches from (edit-and-resend): the entry before the user run `user` is
    /// in, so the edited text replaces the whole prompt. `None` when `user` is not a `user` entry. Works even when
    /// entries are shed.
    #[must_use]
    pub fn edit_point(&self, user: EntryId) -> Option<EntryId> {
        let mut at = self.slot_of(user).filter(|slot| slot.kind == Kind::User)?;
        loop {
            let parent = self.slots.get(at.parent_index()?)?;
            if parent.kind != Kind::User {
                return Some(parent.id);
            }
            at = parent;
        }
    }

    /// Where a retry of assistant entry `answer` branches from: the entry its request ended at, so `resume_run` there
    /// sends that request again. `None` when `answer` is not an `assistant` entry. Works even when entries are shed.
    #[must_use]
    pub fn retry_point(&self, answer: EntryId) -> Option<EntryId> {
        let slot = self
            .slot_of(answer)
            .filter(|slot| slot.kind == Kind::Assistant)?;
        slot.parent_id(&self.slots)
    }

    /// A head name the tree does not use yet: the first of `b1`, `b2`, … that is free. `None` only when every one is
    /// taken, which a journal cannot hold.
    #[must_use]
    pub fn unused_head(&self) -> Option<HeadName> {
        (1..=u32::MAX)
            .filter_map(|n| HeadName::new(format!("b{n}")).ok())
            .find(|name| !self.heads.contains_key(name))
    }
}

/// Encodes a 0-based slot index as `NonZeroU32` (`index + 1`).
fn slot_nz(index: usize) -> Option<NonZeroU32> {
    u32::try_from(index)
        .ok()
        .and_then(|n| n.checked_add(1))
        .and_then(NonZeroU32::new)
}

/// Whether calling `name` can affect the stop-check record (`run/check.rs`).
fn is_check_tool(name: &str) -> bool {
    matches!(name, "write" | "edit" | "move" | "page" | "shell") || crate::mcp::is_mcp_tool(name)
}

/// The images `entries` name, as the journal records them, once each and in hash order.
#[must_use]
pub fn hashes_of(entries: &[Arc<Entry>]) -> Vec<BlobHash> {
    let mut hashes: Vec<BlobHash> = images_named_by(entries)
        .into_iter()
        .map(|(hash, _)| hash)
        .collect();
    crate::sort::ord(&mut hashes);
    hashes.dedup();
    hashes
}

/// The images `entries` name, in the order of the entries, with each one's size as the journal records it. A hash named
/// twice is listed twice: it is two images of a request and one blob.
#[must_use]
pub fn images_named_by(entries: &[Arc<Entry>]) -> Vec<(BlobHash, Bytes)> {
    entries
        .iter()
        .flat_map(|entry| match &entry.body {
            EntryBody::User(user) => user
                .image
                .iter()
                .map(|image| (image.sha256, image.bytes))
                .collect(),
            EntryBody::Tool(tool) => tool
                .result
                .images()
                .iter()
                .map(|image| (image.sha256, image.bytes))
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
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_and_location_layouts_stay_compact() {
        assert_eq!(
            std::mem::size_of::<EntryLocation>(),
            32,
            "EntryLocation packs offset + len + NonZeroU32 line + 16-byte hash with zero padding"
        );
        assert_eq!(
            Tree::slot_size(),
            80,
            "Slot must pack body (40 B) + id (16 B) + at (8 B) + parent (4 B) + turn (4 B) + tally_users (4 B) + waiting (2 B) + kind (1 B) + flags (1 B) with zero padding"
        );
    }
}
