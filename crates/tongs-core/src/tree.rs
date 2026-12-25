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
use crate::image::{BlobHash, ImageSource, Room};
use crate::inbox::{Ledger as InboxLedger, Offset as InboxOffset};
use crate::outcome::Verdict;
use crate::run::requests::Tally;
use crate::store::ByteRange;
use crate::tools::Recorded;
use crate::units::{Bytes, UnixMillis};
use crate::wire::{ReasoningRule, RequestFields};

pub(crate) use view::opens_turn;
pub use view::{Calls, HeadView, Listed, Node, SessionCard, TreeView, title_of};

pub(crate) const FLAG_OPENS_TURN: u8 = 1 << 0;
pub(crate) const FLAG_PRECEDES_PROMPT: u8 = 1 << 1;
pub(crate) const FLAG_POLICY_ALWAYS: u8 = 1 << 2;
pub(crate) const FLAG_TODO_RELEVANT: u8 = 1 << 3;
pub(crate) const FLAG_CHECK_RELEVANT: u8 = 1 << 4;
pub(crate) const FLAG_PATH_INVALID: u8 = 1 << 5;
const FLAG_REASONING_AFTER_USER: u8 = 1 << 6;
const FLAG_REASONING_DROP: u8 = 1 << 7;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineHash([u8; 16]);

impl LineHash {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryLocation {
    offset: u64,
    len: u32,
    line: NonZeroU32,
    hash: LineHash,
}

impl EntryLocation {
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

    #[must_use]
    pub const fn line(self) -> u64 {
        self.line.get() as u64
    }

    #[must_use]
    pub const fn offset(self) -> Bytes {
        Bytes::new(self.offset)
    }

    #[must_use]
    pub const fn len(self) -> Bytes {
        Bytes::new(self.len as u64)
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub const fn range(self) -> ByteRange {
        ByteRange {
            offset: self.offset(),
            len: self.len(),
        }
    }

    #[must_use]
    pub const fn hash(self) -> LineHash {
        self.hash
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryMeta {
    pub id: EntryId,
    pub parent: Option<EntryId>,
    pub at: UnixMillis,
    pub kind: Kind,
    pub location: Option<EntryLocation>,
}

#[derive(Clone, Copy, Debug)]
pub enum EntryRef<'a> {
    Resident(&'a Arc<Entry>),
    Shed(EntryMeta),
}

impl<'a> EntryRef<'a> {
    #[must_use]
    pub fn id(&self) -> EntryId {
        match self {
            Self::Resident(entry) => entry.id,
            Self::Shed(meta) => meta.id,
        }
    }

    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::Resident(entry) => entry.kind(),
            Self::Shed(meta) => meta.kind,
        }
    }

    #[must_use]
    pub const fn as_resident(&self) -> Option<&'a Arc<Entry>> {
        match self {
            Self::Resident(entry) => Some(entry),
            Self::Shed(_) => None,
        }
    }
}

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

    const fn shed_location(&self) -> Option<EntryLocation> {
        match (&self.entry, self.location) {
            (None, Some(location)) => Some(location),
            _ => None,
        }
    }

    const fn is_backed_resident(&self) -> bool {
        self.entry.is_some() && self.location.is_some()
    }

    fn shed(&mut self) -> bool {
        if self.location.is_some() && self.entry.is_some() {
            self.entry = None;
            true
        } else {
            false
        }
    }

    fn hydrate(&mut self, entry: Arc<Entry>) -> bool {
        if self.location.is_some() && self.entry.is_none() {
            self.entry = Some(entry);
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug)]
struct Slot {
    body: Body,
    id: EntryId,
    at: UnixMillis,
    parent: Option<NonZeroU32>,
    turn: u32,
    tally_users: u32,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathWindowSlots {
    pub(crate) full: Vec<usize>,
    pub(crate) compacted: Option<CompactedSlots>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompactedSlots {
    pub(crate) opening: Vec<usize>,
    pub(crate) tail_at: usize,
    pub(crate) header_before_tail: usize,
}

impl PathWindowSlots {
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

#[derive(Clone, Debug)]
pub(crate) enum ActiveWindow {
    Full(Vec<Arc<Entry>>),
    Compacted {
        entries: Vec<Arc<Entry>>,
        tail: usize,
        header_before_tail: Arc<Entry>,
    },
}

impl ActiveWindow {
    pub(crate) fn entries(&self) -> &[Arc<Entry>] {
        match self {
            Self::Full(entries) | Self::Compacted { entries, .. } => entries,
        }
    }
}

#[derive(Clone, Debug)]
struct TreeFacts {
    image_hashes: BTreeSet<BlobHash>,
    engine_entry: Option<EngineEntry>,
    recorded_mode: Recorded,
    policy_start: Option<PolicyEvent>,
    inbox_ledger: InboxLedger,
    last_inbox_offset: Option<InboxOffset>,
    title: Option<String>,
    folder: Folder,
    last_verdict: Option<Verdict>,
    last_request_engine: Option<EngineId>,
    last_request_fields: Option<RequestFields>,
    open_started: BTreeSet<(EntryId, CallId)>,
    last_non_side: Option<usize>,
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

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TreeError {
    #[error(
        "bad_root: line {line} is a {kind} with parent {parent:?}; a journal starts with a header that has none — \
             the journal is damaged; restore it from a copy"
    )]
    BadRoot {
        line: u64,
        kind: Kind,
        parent: Option<EntryId>,
    },
    #[error(
        "second_root: line {line} (entry {id}) has no parent; only the first entry is a root — the entry is not \
             part of this session"
    )]
    SecondRoot { line: u64, id: EntryId },
    #[error(
        "duplicate_id: line {line} repeats entry id {id} — the journal is damaged, or the id seat repeated"
    )]
    DuplicateId { line: u64, id: EntryId },
    #[error(
        "unknown_parent: line {line} (entry {id}) hangs off {parent}, which no earlier line holds — the \
             journal is damaged; restore it from a copy"
    )]
    UnknownParent {
        line: u64,
        id: EntryId,
        parent: EntryId,
    },
    #[error(
        "parent_off_path: line {line} (entry {id}) hangs off {parent}, a {parent_kind}; entries hang off path \
             entries only — the journal is damaged; restore it from a copy"
    )]
    ParentOffPath {
        line: u64,
        id: EntryId,
        parent: EntryId,
        parent_kind: Kind,
    },
    #[error(
        "side_off_head: line {line} (a {kind}) hangs off {parent}, not the active head's entry {head} — the \
             journal is damaged; restore it from a copy"
    )]
    SideOffHead {
        line: u64,
        kind: Kind,
        parent: EntryId,
        head: EntryId,
    },
    #[error(
        "bad_head_target: line {line} moves head `{name}` to {to}, which is not a path entry before it — the \
             journal is damaged; restore it from a copy"
    )]
    BadHeadTarget {
        line: u64,
        name: HeadName,
        to: EntryId,
    },
    #[error(
        "entry_shed: entry {entry} at line {line} has been shed from memory — reload it from the journal before reading its body"
    )]
    EntryShed { entry: EntryId, line: u64 },
}

#[derive(Clone, Debug)]
pub struct Tree {
    slots: Vec<Slot>,
    index: HashMap<EntryId, u32>,
    compaction_tails: Vec<(u32, u32)>,
    resident: usize,
    heads: BTreeMap<HeadName, EntryId>,
    active: HeadName,
    tip: EntryId,
    facts: TreeFacts,
    images: ImageSource,
}

impl Tree {
    pub fn new(root: Arc<Entry>) -> Result<Self, TreeError> {
        Self::new_with_location(root, None, 1)
    }

    pub(crate) fn new_backed(
        root: Arc<Entry>,
        location: Option<EntryLocation>,
    ) -> Result<Self, TreeError> {
        Self::new_with_location(root, location, 1)
    }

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

    pub fn push(&mut self, entry: Arc<Entry>) -> Result<(), TreeError> {
        self.push_with_location(entry, None)
    }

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

    pub(crate) fn install_reloaded(&mut self, reloaded: Vec<(usize, Arc<Entry>)>) {
        for (idx, entry) in reloaded {
            if let Some(slot) = self.slots.get_mut(idx)
                && slot.body.hydrate(entry)
            {
                self.resident = self.resident.saturating_add(1);
            }
        }
    }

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

    pub(crate) fn all_shed_locations(&self) -> Vec<(usize, EntryMeta, EntryLocation)> {
        let mut out = Vec::with_capacity(self.shed_len());
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(location) = slot.body.shed_location() {
                out.push((idx, slot.meta(&self.slots), location));
            }
        }
        out
    }

    #[must_use]
    pub fn images(&self) -> &ImageSource {
        &self.images
    }

    pub(crate) fn images_mut(&mut self) -> &mut ImageSource {
        &mut self.images
    }

    #[must_use]
    pub fn image_hashes(&self) -> Vec<BlobHash> {
        self.facts.image_hashes.iter().copied().collect()
    }

    fn next_line(&self) -> u64 {
        u64::try_from(self.slots.len()).map_or(u64::MAX, |n| n.saturating_add(1))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    #[must_use]
    pub const fn resident_len(&self) -> usize {
        self.resident
    }

    #[must_use]
    pub fn shed_len(&self) -> usize {
        self.slots.len().saturating_sub(self.resident)
    }

    #[must_use]
    pub const fn slot_size() -> usize {
        std::mem::size_of::<Slot>()
    }

    #[must_use]
    pub fn is_hydrated(&self) -> bool {
        self.shed_len() == 0
    }

    #[must_use]
    pub fn root_id(&self) -> EntryId {
        self.slots
            .first()
            .map_or(EntryId::from_bytes([0; 16]), |slot| slot.id)
    }

    #[must_use]
    pub fn contains(&self, id: EntryId) -> bool {
        self.index.contains_key(&id)
    }

    pub(crate) fn slot_index(&self, id: EntryId) -> Option<usize> {
        self.index.get(&id).and_then(|&at| usize::try_from(at).ok())
    }

    pub(crate) fn slot_id(&self, idx: usize) -> Option<EntryId> {
        self.slots.get(idx).map(|slot| slot.id)
    }

    pub(crate) fn path_depth(&self, tip: EntryId, target: EntryId) -> Option<usize> {
        let target_slot = self.slot_index(target)?;
        let path = self.path_slot_indices(tip)?;
        path.iter().position(|&idx| idx == target_slot)
    }

    fn slot_of(&self, id: EntryId) -> Option<&Slot> {
        self.slot_index(id).and_then(|at| self.slots.get(at))
    }

    #[must_use]
    pub fn meta(&self, id: EntryId) -> Option<EntryMeta> {
        self.slot_of(id).map(|slot| slot.meta(&self.slots))
    }

    #[must_use]
    pub fn slot(&self, id: EntryId) -> Option<EntryRef<'_>> {
        self.slot_of(id).map(|slot| match slot.body.as_resident() {
            Some(entry) => EntryRef::Resident(entry),
            None => EntryRef::Shed(slot.meta(&self.slots)),
        })
    }

    #[must_use]
    pub fn slots(&self) -> impl ExactSizeIterator<Item = EntryRef<'_>> + DoubleEndedIterator {
        self.slots.iter().map(|slot| match slot.body.as_resident() {
            Some(entry) => EntryRef::Resident(entry),
            None => EntryRef::Shed(slot.meta(&self.slots)),
        })
    }

    #[must_use]
    pub fn resident_entries(&self) -> impl DoubleEndedIterator<Item = &Arc<Entry>> {
        self.slots.iter().filter_map(|slot| slot.body.as_resident())
    }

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

    #[must_use]
    pub fn get(&self, id: EntryId) -> Option<&Arc<Entry>> {
        self.slot_of(id).and_then(|slot| slot.body.as_resident())
    }

    #[must_use]
    pub fn engine_entry(&self) -> Option<&EngineEntry> {
        self.facts.engine_entry.as_ref()
    }

    pub(crate) const fn recorded_mode(&self) -> Recorded {
        self.facts.recorded_mode
    }

    pub(crate) const fn policy_start(&self) -> Option<&PolicyEvent> {
        self.facts.policy_start.as_ref()
    }

    pub(crate) const fn inbox_ledger(&self) -> &InboxLedger {
        &self.facts.inbox_ledger
    }

    pub(crate) const fn last_inbox_offset(&self) -> Option<InboxOffset> {
        self.facts.last_inbox_offset
    }

    pub(crate) const fn last_request_fields(&self) -> Option<&RequestFields> {
        self.facts.last_request_fields.as_ref()
    }

    pub(crate) fn title(&self) -> &str {
        self.facts.title.as_deref().unwrap_or_default()
    }

    pub(crate) const fn folder(&self) -> &Folder {
        &self.facts.folder
    }

    pub(crate) const fn last_activity(&self) -> UnixMillis {
        self.facts.last_at
    }

    pub(crate) const fn last_verdict(&self) -> Option<&Verdict> {
        self.facts.last_verdict.as_ref()
    }

    pub(crate) const fn last_request_engine(&self) -> Option<&EngineId> {
        self.facts.last_request_engine.as_ref()
    }

    pub(crate) fn has_unanswered_started(&self) -> bool {
        !self.facts.open_started.is_empty()
    }

    pub(crate) fn last_non_side(&self) -> Option<&Arc<Entry>> {
        self.facts
            .last_non_side
            .and_then(|idx| self.slots.get(idx))
            .and_then(|slot| slot.body.as_resident())
    }

    pub(crate) fn active_tally(&self) -> Tally {
        self.slot_of(self.tip)
            .map_or_else(Tally::default, Slot::tally)
    }

    pub(crate) fn tally_at(&self, id: EntryId) -> Option<Tally> {
        self.slot_of(id).map(Slot::tally)
    }

    pub(crate) fn active_turns(&self) -> u32 {
        self.slot_of(self.tip).map_or(0, |slot| slot.turn)
    }

    #[must_use]
    pub fn turn_of(&self, id: EntryId) -> Option<u32> {
        self.slot_of(id).map(|slot| slot.turn)
    }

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

    #[must_use]
    pub fn active(&self) -> &HeadName {
        &self.active
    }

    #[must_use]
    pub fn active_entry(&self) -> EntryId {
        self.tip
    }

    pub fn heads(&self) -> impl Iterator<Item = (&HeadName, EntryId)> {
        self.heads.iter().map(|(name, &id)| (name, id))
    }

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

    #[must_use]
    pub fn path_ids(&self, id: EntryId) -> Option<Vec<EntryId>> {
        let indices = self.path_slot_indices(id)?;
        indices
            .into_iter()
            .map(|idx| self.slots.get(idx).map(|s| s.id))
            .collect()
    }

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

    #[must_use]
    pub fn path(&self) -> Vec<Arc<Entry>> {
        self.path_to(self.active_entry()).unwrap_or_default()
    }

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

    #[must_use]
    pub fn started(&self, entry: EntryId, call: &CallId) -> bool {
        if self.facts.open_started.contains(&(entry, call.clone())) {
            return true;
        }
        self.resident_entries().any(|written| {
            matches!(&written.body, EntryBody::Started(mark) if mark.entry == entry && mark.call == *call)
        })
    }

    #[must_use]
    pub fn head(&self, name: &HeadName) -> Option<EntryId> {
        self.heads.get(name).copied()
    }

    #[must_use]
    pub fn head_path(&self, name: &HeadName) -> Option<Vec<Arc<Entry>>> {
        self.path_to(self.head(name)?)
    }

    #[must_use]
    pub fn is_branch_point(&self, at: EntryId) -> bool {
        self.slot_of(at).is_some_and(|slot| {
            slot.kind.class() == Class::Path
                && slot.waiting == 0
                && !slot.has_flag(FLAG_PATH_INVALID)
        })
    }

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

    #[must_use]
    pub fn retry_point(&self, answer: EntryId) -> Option<EntryId> {
        let slot = self
            .slot_of(answer)
            .filter(|slot| slot.kind == Kind::Assistant)?;
        slot.parent_id(&self.slots)
    }

    #[must_use]
    pub fn unused_head(&self) -> Option<HeadName> {
        (1..=u32::MAX)
            .filter_map(|n| HeadName::new(format!("b{n}")).ok())
            .find(|name| !self.heads.contains_key(name))
    }
}

fn slot_nz(index: usize) -> Option<NonZeroU32> {
    u32::try_from(index)
        .ok()
        .and_then(|n| n.checked_add(1))
        .and_then(NonZeroU32::new)
}

fn is_check_tool(name: &str) -> bool {
    matches!(name, "write" | "edit" | "move" | "page" | "shell") || crate::mcp::is_mcp_tool(name)
}

#[must_use]
pub fn hashes_of(entries: &[Arc<Entry>]) -> Vec<BlobHash> {
    let mut hashes: Vec<BlobHash> = Room::of(entries)
        .carried()
        .iter()
        .map(|&(hash, _)| hash)
        .collect();
    crate::sort::ord(&mut hashes);
    hashes.dedup();
    hashes
}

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
