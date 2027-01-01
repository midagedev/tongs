use std::fmt;
use std::sync::Arc;

use crate::BoxFuture;
use crate::clock::Clock;
use crate::engine::CallId;
use crate::entry::{
    Class, Entry, EntryBody, FieldBuf, Folder, FormatError, Kind, Origin, ToolEntry, ToolResult,
    Why,
};
use crate::ids::{EntryId, Ids, SessionId};
use crate::image::{
    BlobHash, CheckedImage, HELD_BYTES, IMAGES_PER_REQUEST, ImageRoom, ImagesFull, Unavailability,
};
use crate::projection::{OpenCalls, ProjectionError, projected_from};
use crate::store::{
    BlobStore, ByteRange, Durability, FIRST_LINE_MAX, Store, StoreError, StoreLock,
};
use crate::tree::{
    ActiveWindow, EntryLocation, EntryMeta, EntryRef, LineHash, Tree, TreeError, hashes_of,
};
use crate::units::Bytes;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReloadCause {
    Missing,
    Changed,
    Malformed(String),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lost {
    Message,
    Answer,
    Result,
}

impl Lost {
    fn with(body: &EntryBody) -> Option<Self> {
        match body {
            EntryBody::User(user) if user.origin == Origin::Typed => Some(Self::Message),
            EntryBody::Assistant(_) | EntryBody::Partial(_) => Some(Self::Answer),
            EntryBody::Tool(_) => Some(Self::Result),
            EntryBody::User(_)
            | EntryBody::Header(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_)
            | EntryBody::Policy(_) => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("{error}")]
    NotWritten {
        lost: Option<Lost>,
        #[source]
        error: Box<StoreError>,
    },
    #[error(transparent)]
    Format(#[from] FormatError),
    #[error(transparent)]
    Tree(#[from] TreeError),
    #[error(transparent)]
    Path(#[from] ProjectionError),
    #[error(
        "image_not_put: entry {entry} names image {sha256}, whose blob was not written first — write it with put_image before the line that names it"
    )]
    ImageNotPut { entry: EntryId, sha256: BlobHash },
    #[error("too_many_images: {room} — {next}", room = .0, next = .0.next_step())]
    ImagesFull(#[from] ImagesFull),
    #[error(
        "no_blob_store: session {session} has nowhere to keep an image — give the harness a blob store (`HarnessConfig::blob_store`)"
    )]
    NoBlobStore { session: SessionId },
    #[error(
        "empty: session {session}'s journal holds no whole entry — the session was never written; start a new one"
    )]
    Empty { session: SessionId },
    #[error(
        "unsettled: a write to session {session} did not finish — settle the journal before writing again"
    )]
    Unsettled { session: SessionId },
    #[error(
        "header_too_large: the first line of session {session}'s journal would be {size}, over the {bound} a store reads (the system text is {system}, the tool specs {tools}) — shorten the system text or give the session fewer tools"
    )]
    HeaderTooLarge {
        session: SessionId,
        size: Bytes,
        bound: Bytes,
        system: Bytes,
        tools: Bytes,
    },
    #[error(
        "entry_unavailable: session {session}'s entry {entry} at line {line} could not be reloaded ({why}) — the journal was moved, truncated, or edited; restore it from a copy or reopen the session"
    )]
    EntryUnavailable {
        session: SessionId,
        entry: EntryId,
        line: u64,
        why: ReloadCause,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Repair {
    pub cut: Bytes,
    pub calls: Vec<RepairedCall>,
    pub blobs_removed: u32,
}

impl Repair {
    #[must_use]
    pub fn is_clean(&self) -> bool {
        !self.wrote() && self.blobs_removed == 0
    }

    pub(crate) fn wrote(&self) -> bool {
        self.cut != Bytes::new(0) || !self.calls.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepairedCall {
    pub call: CallId,
    pub result: ToolResult,
}

pub struct Journal {
    store: Arc<dyn Store>,
    session: SessionId,
    _lock: StoreLock,
    blobs: Option<Arc<dyn BlobStore>>,
    tree: Tree,
    len: Bytes,
    calls: OpenCalls,
    standing: Standing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    Settled(Tail),
    Unsettled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    Synced,
    Unsynced,
}

impl Tail {
    const fn after(durability: Durability) -> Self {
        match durability {
            Durability::Synced => Self::Synced,
            Durability::Written => Self::Unsynced,
        }
    }
}

impl Standing {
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

struct Loaded {
    tree: Tree,
    len: Bytes,
    calls: OpenCalls,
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

    pub async fn open(
        store: Arc<dyn Store>,
        session: SessionId,
        clock: &dyn Clock,
        ids: &dyn Ids,
    ) -> Result<(Self, Repair), JournalError> {
        Self::open_with_blobs(store, None, session, clock, ids).await
    }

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
            standing: Standing::Settled(Tail::Unsynced).settled(&repair),
        };
        repair.blobs_removed = journal.sweep_blobs().await?;
        let active = journal.tree.active_projected();
        journal.load_path_images(&active).await?;
        Ok((journal, repair))
    }

    #[must_use]
    pub fn with_blobs(mut self, blobs: Option<Arc<dyn BlobStore>>) -> Self {
        self.blobs = blobs;
        self
    }

    pub async fn put_image(&mut self, image: &CheckedImage) -> Result<(), JournalError> {
        self.put_image_within(image, HELD_BYTES).await
    }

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

    pub fn check_room(&self, adding: &[&CheckedImage]) -> Result<(), ImagesFull> {
        self.room_within(adding, HELD_BYTES)
    }

    fn room_within(&self, adding: &[&CheckedImage], budget: Bytes) -> Result<(), ImagesFull> {
        let room = ImageRoom::with(&self.tree.active_projected(), adding.len());
        if room.unseen().saturating_add(adding.len()) > IMAGES_PER_REQUEST {
            return Err(ImagesFull::Count {
                carried: room.unseen(),
                limit: IMAGES_PER_REQUEST,
            });
        }
        let named = room.carried();
        let mut seen: Vec<BlobHash> = Vec::with_capacity(named.len() + adding.len());
        let (mut carried, mut new) = (0_u64, 0_u64);
        for (_, image) in named {
            if !seen.contains(&image.sha256) {
                seen.push(image.sha256);
                carried = carried.saturating_add(image.bytes.get());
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

    fn trim_within(&mut self, budget: Bytes) {
        let keep = hashes_of(&self.tree.active_projected());
        self.tree.images_mut().trim(&keep, budget);
    }

    pub(crate) fn release_refused_move(&mut self) {
        self.trim_within(HELD_BYTES);
    }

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

    pub(crate) async fn take_back_images(
        &mut self,
        tail_start: EntryId,
    ) -> Result<(), JournalError> {
        let active = self.tree.active_projected();
        if ImageRoom::of(&active).let_go() == 0 {
            return Ok(());
        }
        let Some(tail) = active.iter().position(|earlier| earlier.id == tail_start) else {
            return Ok(());
        };
        let mut window = crate::compaction::opening(&active, tail)
            .and_then(|range| active.get(range))
            .unwrap_or_default()
            .to_vec();
        window.extend_from_slice(active.get(tail..).unwrap_or_default());
        self.load_path_images(&window).await?;
        for &(entry, image) in ImageRoom::of(&window).carried() {
            if let Err(lost) = self.tree.images().verified(&image) {
                return Err(ProjectionError::ImageUnavailable {
                    entry,
                    sha256: lost.sha256,
                    why: lost.why,
                }
                .into());
            }
        }
        Ok(())
    }

    pub async fn load_path_images(&mut self, path: &[Arc<Entry>]) -> Result<(), JournalError> {
        self.load_within(path, HELD_BYTES).await
    }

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

    pub async fn view(store: &dyn Store, session: SessionId) -> Result<Tree, JournalError> {
        Ok(Self::peek(store, session).await?.0)
    }

    pub async fn peek(
        store: &dyn Store,
        session: SessionId,
    ) -> Result<(Tree, Bytes), JournalError> {
        let bytes = store.read(&session).await?;
        let whole = whole_lines(&bytes);
        let pending = Bytes::of_len(bytes.len() - whole.len());
        Ok((replay(whole, session, ReplayBacking::Unbacked)?, pending))
    }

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

    pub async fn append(
        &mut self,
        entry: Entry,
        durability: Durability,
    ) -> Result<Arc<Entry>, JournalError> {
        self.append_within(entry, durability, HELD_BYTES).await
    }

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

        self.standing = Standing::Unsettled;
        self.store
            .append(&self.session, &line, durability)
            .await
            .map_err(|error| JournalError::NotWritten {
                lost: Lost::with(&entry.body),
                error: Box::new(error),
            })?;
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

    pub async fn settle(
        &mut self,
        clock: &dyn Clock,
        ids: &dyn Ids,
    ) -> Result<Repair, JournalError> {
        let before = std::mem::replace(&mut self.standing, Standing::Unsettled);
        let loaded = load(self.store.as_ref(), self.session, clock, ids).await?;
        let mut repair = loaded.repair;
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

    pub async fn sync(&mut self) -> Result<(), JournalError> {
        match self.standing {
            Standing::Settled(Tail::Synced) => Ok(()),
            Standing::Settled(Tail::Unsynced) => {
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

    pub fn shed_inactive(&mut self) -> usize {
        self.tree.shed_for_active()
    }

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

    pub async fn hydrate_tree(&self) -> Result<Tree, JournalError> {
        hydrate_tree(self.store.as_ref(), self.session, &self.tree).await
    }

    pub(crate) fn store(&self) -> &Arc<dyn Store> {
        &self.store
    }

    #[must_use]
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    #[must_use]
    pub fn session(&self) -> SessionId {
        self.session
    }

    #[must_use]
    pub fn len(&self) -> Bytes {
        self.len
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == Bytes::new(0)
    }

    #[must_use]
    pub fn is_unsettled(&self) -> bool {
        match self.standing {
            Standing::Settled(Tail::Synced | Tail::Unsynced) => false,
            Standing::Unsettled => true,
        }
    }
}

pub(crate) type ReloadedEntries = Vec<(usize, Arc<Entry>)>;

pub(crate) type LoadedWindow = Option<(ActiveWindow, ReloadedEntries)>;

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

pub(crate) fn reload_slots<'a>(
    store: &'a dyn Store,
    session: SessionId,
    tree: &'a Tree,
    indices: &[usize],
) -> BoxFuture<'a, Result<ReloadedEntries, JournalError>> {
    let locations = tree.shed_locations(indices);
    reload_locations(store, session, locations)
}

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

fn whole_lines(bytes: &[u8]) -> &[u8] {
    let whole = memchr::memrchr(b'\n', bytes).map_or(0, |at| at + 1);
    bytes.get(..whole).unwrap_or_default()
}

#[derive(Clone, Copy)]
enum ReplayBacking {
    Backed,
    Unbacked,
}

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

fn wanted_blobs(entries: &[Arc<Entry>]) -> Vec<(BlobHash, Bytes)> {
    let mut wanted: Vec<(BlobHash, Bytes)> = Vec::new();
    for (_, image) in ImageRoom::of(entries).carried().iter().rev() {
        if wanted.iter().all(|(seen, _)| *seen != image.sha256) {
            wanted.push((image.sha256, image.bytes));
        }
    }
    wanted
}

#[cfg(test)]
mod tests;
