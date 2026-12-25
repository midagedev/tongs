use std::collections::VecDeque;
use std::sync::Arc;

use crate::compaction::{Cut, SummaryTry};
use crate::digest::PrefixDigest;
use crate::engine::CallId;
use crate::entry::{Class, Entry, EntryBody, Folder, HeaderEntry, Kind, Why};
use crate::ids::EntryId;
use crate::image::{
    BlobHash, ImageRef, ImageRoom, ImageSource, ImageUnavailable, LET_GO_NOTE, SentImage,
    ToolImage, Unavailability, images_of,
};
use crate::outcome::{FieldsShape, ItemMark, ItemRole, SentShape};
use crate::tree::ActiveWindow;
use crate::units::Bytes;
use crate::wire::{
    ChatRequest, ReasoningRule, RequestFields, UserPart, WireHeader, WireMessage, WireProfile,
    WireVersion,
};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProjectionError {
    #[error(
        "no_header: the path does not start at a header — project a path from the journal's root"
    )]
    NoHeader,
    #[error(
        "not_a_path_entry: entry {id} is a {kind}, which is never on a path — project path entries only"
    )]
    NotAPathEntry { id: EntryId, kind: Kind },
    #[error(
        "not_an_extension: entry {id} hangs off {parent:?}, not the path's last entry {tip} — project the path it \
             is on"
    )]
    NotAnExtension {
        id: EntryId,
        parent: Option<EntryId>,
        tip: EntryId,
    },
    #[error(
        "tail_start_off_path: compaction {header} keeps a tail from {tail_start}, which is not on the path before \
             it — the journal is damaged; branch from before the compaction"
    )]
    TailStartOffPath {
        header: EntryId,
        tail_start: EntryId,
    },
    #[error(
        "unanswered_calls: entry {at} follows calls {calls:?} that have no tool entry — repair the journal \
             (reopen the session)"
    )]
    UnansweredCalls { at: EntryId, calls: Vec<CallId> },
    #[error(
        "unexpected_tool: tool entry {id} answers `{call}`, which is not the next call waiting for a result — \
             the journal is damaged; restore it from a copy"
    )]
    UnexpectedTool { id: EntryId, call: CallId },
    #[error(
        "calls_pending: calls {calls:?} have no tool entry yet, so the path cannot be sent — answer them first"
    )]
    CallsPending { calls: Vec<CallId> },
    #[error(
        "image_unavailable: entry {entry}'s image {sha256} is {why} — a path that holds it cannot be sent; {}",
        why.next_step()
    )]
    ImageUnavailable {
        entry: EntryId,
        sha256: BlobHash,
        why: Unavailability,
    },
    #[error(
        "unsupported_wire: the header asks for wire {version}; this build renders v1 — upgrade tongs"
    )]
    UnsupportedWire { version: WireVersion },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OpenCalls {
    assistant: Option<EntryId>,
    waiting: VecDeque<CallId>,
    shown: Vec<ToolImage>,
}

impl OpenCalls {
    pub(crate) fn observe(&mut self, entry: &Entry) -> Result<(), ProjectionError> {
        match &entry.body {
            EntryBody::Tool(tool) => {
                if self.waiting.front() != Some(&tool.call) {
                    return Err(ProjectionError::UnexpectedTool {
                        id: entry.id,
                        call: tool.call.clone(),
                    });
                }
                self.waiting.pop_front();
                self.shown.extend(tool.result.images().iter().cloned());
            }
            EntryBody::Header(_)
            | EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Assistant(_) => {
                if !self.waiting.is_empty() {
                    return Err(ProjectionError::UnansweredCalls {
                        at: entry.id,
                        calls: self.waiting.iter().cloned().collect(),
                    });
                }
                self.shown.clear();
                if let EntryBody::Assistant(assistant) = &entry.body {
                    self.assistant = Some(entry.id);
                    self.waiting = assistant
                        .answer
                        .calls
                        .iter()
                        .map(|call| call.id.clone())
                        .collect();
                }
            }
            EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_)
            | EntryBody::Policy(_) => {
                return Err(ProjectionError::NotAPathEntry {
                    id: entry.id,
                    kind: entry.kind(),
                });
            }
        }
        Ok(())
    }

    pub(crate) fn release(&mut self) -> Vec<ToolImage> {
        if self.waiting.is_empty() {
            std::mem::take(&mut self.shown)
        } else {
            Vec::new()
        }
    }

    pub(crate) fn assistant(&self) -> Option<EntryId> {
        self.assistant.filter(|_| !self.waiting.is_empty())
    }

    pub(crate) fn waiting(&self) -> &VecDeque<CallId> {
        &self.waiting
    }
}

fn last_compaction(path: &[Arc<Entry>]) -> Option<(usize, EntryId)> {
    path.iter()
        .enumerate()
        .rev()
        .find_map(|(at, entry)| match &entry.body {
            EntryBody::Header(h) => match &h.why {
                Why::Compaction(compaction) => Some((at, compaction.tail_start)),
                Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
            },
            EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Command(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Cut(_)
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
            | EntryBody::Policy(_) => None,
        })
}

#[must_use]
pub fn projected_from(path: &[Arc<Entry>]) -> Vec<Arc<Entry>> {
    let Some((at, tail_start)) = last_compaction(path) else {
        return path.to_vec();
    };
    let Some(tail) = path
        .get(..at)
        .and_then(|before| before.iter().position(|entry| entry.id == tail_start))
    else {
        return path.to_vec();
    };
    let opening = crate::compaction::opening(path, tail)
        .and_then(|range| path.get(range))
        .unwrap_or_default();
    opening
        .iter()
        .chain(path.get(tail..).unwrap_or_default())
        .map(Arc::clone)
        .collect()
}

#[derive(Clone, Debug)]
struct CompactedWindow {
    tail: usize,
    header_before_tail: Arc<Entry>,
}

#[derive(Clone, Debug)]
pub struct Projection {
    path: Vec<Arc<Entry>>,
    compacted: Option<CompactedWindow>,
    profile: WireProfile,
    header: WireHeader,
    root: PrefixDigest,
    tools_digest: Option<PrefixDigest>,
    settings_digest: Option<PrefixDigest>,
    last_compaction: Option<EntryId>,
    messages: Vec<WireMessage>,
    marks: Vec<ItemMark>,
    open: Vec<Piece>,
    calls: OpenCalls,
    unsendable: Option<Lost>,
    images: PathImages,
    met: usize,
    let_go: usize,
    told_from: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathImages {
    pub count: usize,
    pub first: Option<EntryId>,
}

#[derive(Clone, Debug)]
enum Piece {
    Entry(Arc<Entry>),
    Label(String),
    Note(String),
    Image(SentImage),
}

struct Pieces {
    joining: Vec<Piece>,
    lost: Option<Lost>,
    met: usize,
}

#[derive(Clone, Copy, Debug)]
struct Lost {
    entry: EntryId,
    image: ImageUnavailable,
}

impl Lost {
    const fn error(self) -> ProjectionError {
        ProjectionError::ImageUnavailable {
            entry: self.entry,
            sha256: self.image.sha256,
            why: self.image.why,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unreadable {
    Refuse,
    Note,
}

#[derive(Clone, Copy)]
struct Reading<'a> {
    images: &'a ImageSource,
    unreadable: Unreadable,
    let_go: usize,
}

impl<'a> Reading<'a> {
    const fn new(images: &'a ImageSource, unreadable: Unreadable) -> Self {
        Self {
            images,
            unreadable,
            let_go: 0,
        }
    }

    const fn after(self, let_go: usize) -> Self {
        Self { let_go, ..self }
    }
}

impl Projection {
    pub fn new(path: Vec<Arc<Entry>>) -> Result<Self, ProjectionError> {
        Self::build(path, Reading::new(&ImageSource::new(), Unreadable::Refuse))
    }

    pub fn with_images(
        path: Vec<Arc<Entry>>,
        images: &ImageSource,
    ) -> Result<Self, ProjectionError> {
        Self::build(path, Reading::new(images, Unreadable::Refuse))
    }

    pub(crate) fn with_images_after(
        path: Vec<Arc<Entry>>,
        images: &ImageSource,
        let_go: usize,
    ) -> Result<Self, ProjectionError> {
        Self::build(path, Reading::new(images, Unreadable::Refuse).after(let_go))
    }

    pub fn open(path: Vec<Arc<Entry>>, images: &ImageSource) -> Result<Self, ProjectionError> {
        Self::build(path, Reading::new(images, Unreadable::Note))
    }

    pub(crate) fn open_window(
        window: ActiveWindow,
        images: &ImageSource,
    ) -> Result<Self, ProjectionError> {
        Self::build_window(window, Reading::new(images, Unreadable::Note))
    }

    pub(crate) fn with_images_window(
        window: ActiveWindow,
        images: &ImageSource,
    ) -> Result<Self, ProjectionError> {
        Self::build_window(window, Reading::new(images, Unreadable::Refuse))
    }

    fn build_window(window: ActiveWindow, reading: Reading<'_>) -> Result<Self, ProjectionError> {
        match window {
            ActiveWindow::Full(path) => Self::build(path, reading),
            ActiveWindow::Compacted {
                entries,
                tail,
                header_before_tail,
            } => Self::build_compacted(entries, tail, header_before_tail, reading),
        }
    }

    #[inline(never)]
    fn init_from(
        entries: &[Arc<Entry>],
        compacted: Option<CompactedWindow>,
        told_from: usize,
    ) -> Result<Self, ProjectionError> {
        let last_header = entries
            .iter()
            .rev()
            .find(|entry| entry.kind() == Kind::Header);
        let Some(EntryBody::Header(h)) = last_header.map(|entry| &entry.body) else {
            return Err(ProjectionError::NoHeader);
        };
        if h.wire.version != WireVersion::V1 {
            return Err(ProjectionError::UnsupportedWire {
                version: h.wire.version,
            });
        }
        let header = WireHeader::new(h.tools.as_ref(), h.settings.as_ref());
        let root = PrefixDigest::root(h.wire.version, header.as_bytes());
        let tools_digest = h
            .tools
            .as_ref()
            .map(|tools| PrefixDigest::of_bytes(b"tongs-tools", tools.as_json().as_bytes()));
        let settings_digest = h.settings.as_ref().map(|settings| {
            PrefixDigest::of_bytes(b"tongs-settings", settings.as_json().as_bytes())
        });
        let last_compaction = last_compaction(entries)
            .and_then(|(at, _)| entries.get(at))
            .map(|entry| entry.id);
        let mut projection = Self {
            path: Vec::new(),
            compacted,
            profile: h.wire,
            header,
            root,
            tools_digest,
            settings_digest,
            last_compaction,
            messages: Vec::with_capacity(entries.len()),
            marks: Vec::with_capacity(entries.len()),
            open: Vec::new(),
            calls: OpenCalls::default(),
            unsendable: None,
            images: PathImages::default(),
            met: 0,
            let_go: 0,
            told_from,
        };
        if !h.system.is_empty() {
            projection.close(WireMessage::system(&h.system), ItemRole::System, false);
        }
        Ok(projection)
    }

    #[inline(never)]
    fn build(path: Vec<Arc<Entry>>, reading: Reading<'_>) -> Result<Self, ProjectionError> {
        check_path(&path)?;
        if let Some((c, tail_start)) = last_compaction(&path) {
            let before = path.get(..c).unwrap_or_default();
            let Some(tail) = before.iter().position(|entry| entry.id == tail_start) else {
                let header = path.get(c).map_or(tail_start, |entry| entry.id);
                return Err(ProjectionError::TailStartOffPath { header, tail_start });
            };
            let opening = crate::compaction::opening(before, tail)
                .and_then(|range| before.get(range))
                .unwrap_or_default();
            let header_before_tail = before
                .get(..tail)
                .unwrap_or_default()
                .iter()
                .rev()
                .find(|entry| entry.kind() == Kind::Header)
                .or_else(|| path.first())
                .cloned()
                .ok_or(ProjectionError::NoHeader)?;
            let tail_entries = path.get(tail..).unwrap_or_default();
            let mut trimmed = Vec::with_capacity(opening.len() + tail_entries.len());
            trimmed.extend(opening.iter().cloned());
            trimmed.extend(tail_entries.iter().cloned());
            return Self::build_compacted(trimmed, opening.len(), header_before_tail, reading);
        }

        let mut projection = Self::init_from(&path, None, 1)?;
        projection.let_go = ImageRoom::of(&path).let_go().max(reading.let_go);
        for entry in path.get(1..).unwrap_or_default() {
            projection.absorb(entry, reading)?;
        }
        projection.path = path;
        Ok(projection)
    }

    #[inline(never)]
    fn build_compacted(
        entries: Vec<Arc<Entry>>,
        tail: usize,
        header_before_tail: Arc<Entry>,
        reading: Reading<'_>,
    ) -> Result<Self, ProjectionError> {
        check_compacted_window(&entries, tail, &header_before_tail)?;
        let Some((c, tail_start)) = last_compaction(&entries) else {
            return Err(ProjectionError::NoHeader);
        };
        if c < tail || entries.get(tail).is_none_or(|entry| entry.id != tail_start) {
            let header = entries.get(c).map_or(tail_start, |entry| entry.id);
            return Err(ProjectionError::TailStartOffPath { header, tail_start });
        }
        let mut projection = Self::init_from(
            &entries,
            Some(CompactedWindow {
                tail,
                header_before_tail,
            }),
            0,
        )?;
        projection.let_go = ImageRoom::of(&entries).let_go().max(reading.let_go);
        for entry in entries.get(..tail).unwrap_or_default() {
            projection.absorb(entry, reading)?;
        }
        if let Some(summary) = entries.get(c) {
            projection.calls.observe(summary)?;
            projection.open.push(Piece::Entry(Arc::clone(summary)));
        }
        let kept = entries.get(tail..c).unwrap_or_default();
        let rest = entries.get(c + 1..).unwrap_or_default();
        for entry in kept.iter().chain(rest) {
            projection.absorb(entry, reading)?;
        }
        projection.path = entries;
        Ok(projection)
    }

    pub fn push(&mut self, entry: Arc<Entry>) -> Result<(), ProjectionError> {
        self.push_with(entry, &ImageSource::new())
    }

    pub fn push_with(
        &mut self,
        entry: Arc<Entry>,
        images: &ImageSource,
    ) -> Result<(), ProjectionError> {
        let unreadable = if entry.kind() == Kind::Header && self.unsendable.is_some() {
            Unreadable::Note
        } else {
            Unreadable::Refuse
        };
        self.push_as(entry, Reading::new(images, unreadable))
    }

    pub fn push_open(
        &mut self,
        entry: Arc<Entry>,
        images: &ImageSource,
    ) -> Result<(), ProjectionError> {
        self.push_as(entry, Reading::new(images, Unreadable::Note))
    }

    fn push_as(&mut self, entry: Arc<Entry>, reading: Reading<'_>) -> Result<(), ProjectionError> {
        if entry.kind().class() != Class::Path {
            return Err(ProjectionError::NotAPathEntry {
                id: entry.id,
                kind: entry.kind(),
            });
        }
        let tip = self.tip();
        if entry.parent != Some(tip) {
            return Err(ProjectionError::NotAnExtension {
                id: entry.id,
                parent: entry.parent,
                tip,
            });
        }
        if entry.kind() == Kind::Header {
            if let Some(cw) = &self.compacted {
                if let EntryBody::Header(header) = &entry.body
                    && let Why::Compaction(compaction) = &header.why
                {
                    let Some(new_tail) = self
                        .path
                        .iter()
                        .position(|earlier| earlier.id == compaction.tail_start)
                    else {
                        return Err(ProjectionError::TailStartOffPath {
                            header: entry.id,
                            tail_start: compaction.tail_start,
                        });
                    };
                    let opening = crate::compaction::opening(&self.path, new_tail)
                        .and_then(|range| self.path.get(range))
                        .unwrap_or_default();
                    let header_before_tail = self
                        .path
                        .get(..new_tail)
                        .unwrap_or_default()
                        .iter()
                        .rev()
                        .find(|earlier| earlier.kind() == Kind::Header)
                        .cloned()
                        .unwrap_or_else(|| Arc::clone(&cw.header_before_tail));
                    let tail_entries = self.path.get(new_tail..).unwrap_or_default();
                    let mut trimmed = Vec::with_capacity(opening.len() + tail_entries.len() + 1);
                    trimmed.extend(opening.iter().cloned());
                    trimmed.extend(tail_entries.iter().cloned());
                    trimmed.push(entry);
                    *self =
                        Self::build_compacted(trimmed, opening.len(), header_before_tail, reading)?;
                    return Ok(());
                }
                let mut entries = Vec::with_capacity(self.path.len() + 1);
                entries.extend(self.path.iter().cloned());
                entries.push(entry);
                *self = Self::build_compacted(
                    entries,
                    cw.tail,
                    Arc::clone(&cw.header_before_tail),
                    reading,
                )?;
                return Ok(());
            }
            let mut path = Vec::with_capacity(self.path.len() + 1);
            path.extend(self.path.iter().cloned());
            path.push(entry);
            *self = Self::build(path, reading)?;
            return Ok(());
        }
        if !images_of(&entry).is_empty() {
            let mut window = Vec::with_capacity(self.path.len() + 1);
            window.extend(self.path.iter().cloned());
            window.push(Arc::clone(&entry));
            if ImageRoom::of(&window).let_go() > self.let_go {
                *self = match &self.compacted {
                    Some(cw) => Self::build_compacted(
                        window,
                        cw.tail,
                        Arc::clone(&cw.header_before_tail),
                        reading,
                    )?,
                    None => Self::build(window, reading)?,
                };
                return Ok(());
            }
        }
        self.absorb(&entry, reading)?;
        self.path.push(entry);
        Ok(())
    }

    fn pieces_of(
        &self,
        entry: &Arc<Entry>,
        calls: &mut OpenCalls,
        reading: Reading<'_>,
    ) -> Result<Pieces, ProjectionError> {
        let mut pieces = Vec::new();
        let mut lost = None;
        let mut resolve = |image: &ImageRef| match reading.images.verified(image) {
            Ok(sent) => Ok(Some(sent)),
            Err(image) => match reading.unreadable {
                Unreadable::Refuse => Err(Lost {
                    entry: entry.id,
                    image,
                }
                .error()),
                Unreadable::Note => {
                    lost.get_or_insert(Lost {
                        entry: entry.id,
                        image,
                    });
                    Ok(None)
                }
            },
        };
        let mut met = self.met;
        let mut is_let_go = || {
            met = met.saturating_add(1);
            met <= self.let_go
        };
        match &entry.body {
            EntryBody::User(user) => {
                pieces.push(Piece::Entry(Arc::clone(entry)));
                if let Some(image) = &user.image {
                    if is_let_go() {
                        pieces.push(Piece::Note(LET_GO_NOTE.to_owned()));
                    } else if let Some(sent) = resolve(image)? {
                        pieces.push(Piece::Image(sent));
                    }
                }
            }
            EntryBody::Command(command) => pieces.push(Piece::Note(command.note())),
            EntryBody::Note(note) => pieces.push(Piece::Note(note.text.clone())),
            EntryBody::Hook(hook) => pieces.push(Piece::Note(hook.text.clone())),
            EntryBody::Tool(_) => {
                for shown in calls.release() {
                    if is_let_go() {
                        pieces.push(Piece::Label(shown.label));
                        pieces.push(Piece::Note(LET_GO_NOTE.to_owned()));
                    } else if let Some(sent) = resolve(&shown.image())? {
                        pieces.push(Piece::Label(shown.label));
                        pieces.push(Piece::Image(sent));
                    }
                }
            }
            EntryBody::Assistant(_)
            | EntryBody::Header(_)
            | EntryBody::Cut(_)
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
            | EntryBody::Policy(_) => {}
        }
        Ok(Pieces {
            joining: pieces,
            lost,
            met,
        })
    }

    fn absorb(&mut self, entry: &Arc<Entry>, reading: Reading<'_>) -> Result<(), ProjectionError> {
        let mut calls = self.calls.clone();
        calls.observe(entry)?;
        let Pieces {
            joining: pieces,
            lost,
            met,
        } = self.pieces_of(entry, &mut calls, reading)?;
        self.calls = calls;
        self.met = met;
        if self.unsendable.is_none() {
            self.unsendable = lost;
        }
        let joined = pieces
            .iter()
            .filter(|piece| matches!(piece, Piece::Image(_)))
            .count();
        if joined > 0 {
            self.images.count = self.images.count.saturating_add(joined);
            self.images.first.get_or_insert(entry.id);
        }
        match &entry.body {
            EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_) => {
                self.open.extend(pieces);
            }
            EntryBody::Assistant(assistant) => {
                self.close_open();
                let has_reasoning = self.profile.reasoning == ReasoningRule::Send
                    && !assistant.answer.reasoning.is_empty();
                self.close(
                    WireMessage::assistant(&assistant.answer, self.profile.reasoning),
                    ItemRole::Assistant,
                    has_reasoning,
                );
            }
            EntryBody::Tool(tool) => {
                self.close_open();
                self.close(
                    WireMessage::tool(&tool.call, &tool.result),
                    ItemRole::Tool,
                    false,
                );
                self.open.extend(pieces);
            }
            EntryBody::Cut(cut) => {
                self.close_open();
                let has_reasoning = self.profile.reasoning == ReasoningRule::Send
                    && !cut.answer.reasoning.is_empty();
                self.close(
                    WireMessage::assistant(&cut.answer, self.profile.reasoning),
                    ItemRole::Assistant,
                    has_reasoning,
                );
                self.open.push(Piece::Note(cut.note()));
            }
            EntryBody::Header(_)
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
            | EntryBody::Policy(_) => {}
        }
        Ok(())
    }

    fn close_open(&mut self) {
        if !self.open.is_empty() {
            let message = WireMessage::user(&self.open_parts());
            self.open.clear();
            self.close(message, ItemRole::User, false);
        }
    }

    fn open_parts(&self) -> Vec<UserPart<'_>> {
        self.open
            .iter()
            .filter_map(|piece| match piece {
                Piece::Entry(entry) => match &entry.body {
                    EntryBody::User(user) => Some(UserPart::Text(user.text.as_str())),
                    EntryBody::Header(header) => match &header.why {
                        Why::Compaction(compaction) => {
                            Some(UserPart::Text(compaction.summary.as_str()))
                        }
                        Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
                    },
                    EntryBody::Assistant(_)
                    | EntryBody::Tool(_)
                    | EntryBody::Command(_)
                    | EntryBody::Note(_)
                    | EntryBody::Hook(_)
                    | EntryBody::Cut(_)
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
                    | EntryBody::Policy(_) => None,
                },
                Piece::Label(text) | Piece::Note(text) => Some(UserPart::Text(text.as_str())),
                Piece::Image(image) => Some(UserPart::Image(image)),
            })
            .collect()
    }

    fn close(&mut self, message: WireMessage, role: ItemRole, has_reasoning: bool) {
        let previous = self.marks.last().map_or(self.root, |mark| mark.digest);
        let bytes = Bytes::of_len(message.as_bytes().len());
        let digest = previous.extend(message.as_bytes());
        self.marks.push(ItemMark {
            digest,
            bytes,
            role,
            has_reasoning,
        });
        self.messages.push(message);
    }

    pub(crate) fn tip(&self) -> EntryId {
        self.path.last().map_or(self.root_id(), |entry| entry.id)
    }

    fn root_id(&self) -> EntryId {
        self.path
            .first()
            .map_or(EntryId::from_bytes([0; 16]), |root| root.id)
    }

    pub fn request(&self, fields: RequestFields) -> Result<ChatRequest, ProjectionError> {
        self.request_with(fields, None)
    }

    pub fn request_ending_with(
        &self,
        fields: RequestFields,
        instruction: &str,
    ) -> Result<ChatRequest, ProjectionError> {
        self.request_with(fields, Some(instruction))
    }

    fn request_with(
        &self,
        fields: RequestFields,
        extra: Option<&str>,
    ) -> Result<ChatRequest, ProjectionError> {
        self.sendable()?;
        if !self.calls.waiting().is_empty() {
            return Err(ProjectionError::CallsPending {
                calls: self.calls.waiting().iter().cloned().collect(),
            });
        }
        let mut messages = Vec::with_capacity(self.messages.len() + 1);
        messages.extend(self.messages.iter().cloned());
        let mut digest = self.marks.last().map_or(self.root, |mark| mark.digest);
        let mut parts = self.open_parts();
        parts.extend(extra.map(UserPart::Text));
        if !parts.is_empty() {
            let open = WireMessage::user(&parts);
            digest = digest.extend(open.as_bytes());
            messages.push(open);
        }
        Ok(ChatRequest::from_parts(
            self.header.clone(),
            messages,
            fields,
            digest,
        ))
    }

    pub fn sendable(&self) -> Result<(), ProjectionError> {
        self.unsendable.map_or(Ok(()), |lost| Err(lost.error()))
    }

    #[must_use]
    pub const fn images(&self) -> PathImages {
        self.images
    }

    pub(crate) const fn let_go(&self) -> usize {
        self.let_go
    }

    #[inline(never)]
    pub(crate) fn summary_request(
        &self,
        cut: &Cut,
        images: &ImageSource,
        fields: RequestFields,
        attempt: SummaryTry,
        extra: &[String],
    ) -> Result<ChatRequest, ProjectionError> {
        let Some(cw) = &self.compacted else {
            return cut.request_asking_with_extra(&self.path, images, fields, attempt, extra);
        };
        let off_path = || ProjectionError::TailStartOffPath {
            header: self.path.last().map_or(cut.tail_start, |entry| entry.id),
            tail_start: cut.tail_start,
        };
        let at = self
            .path
            .iter()
            .position(|entry| entry.id == cut.tail_start)
            .ok_or_else(off_path)?;
        let before = self.path.get(..at).ok_or_else(off_path)?;
        let after = self.path.get(at..).ok_or_else(off_path)?;
        let mut entries = before.to_vec();
        let carried = after.iter().rev().find_map(|entry| {
            let EntryBody::Header(header) = &entry.body else {
                return None;
            };
            matches!(header.why, Why::Compaction(_)).then_some((entry, header))
        });
        if let Some((carried, compaction)) = carried {
            let in_force = before
                .iter()
                .rev()
                .find_map(|entry| match &entry.body {
                    EntryBody::Header(header) => Some(header),
                    EntryBody::User(_)
                    | EntryBody::Assistant(_)
                    | EntryBody::Tool(_)
                    | EntryBody::Command(_)
                    | EntryBody::Note(_)
                    | EntryBody::Hook(_)
                    | EntryBody::Cut(_)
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
                    | EntryBody::Policy(_) => None,
                })
                .or_else(|| match &cw.header_before_tail.body {
                    EntryBody::Header(header) => Some(header),
                    EntryBody::User(_)
                    | EntryBody::Assistant(_)
                    | EntryBody::Tool(_)
                    | EntryBody::Command(_)
                    | EntryBody::Note(_)
                    | EntryBody::Hook(_)
                    | EntryBody::Cut(_)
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
                    | EntryBody::Policy(_) => None,
                });
            if let (Some(in_force), Some(tip)) = (in_force, before.last()) {
                entries.push(Arc::new(Entry {
                    id: carried.id,
                    parent: Some(tip.id),
                    at: carried.at,
                    body: EntryBody::Header(HeaderEntry {
                        system: in_force.system.clone(),
                        tools: in_force.tools.clone(),
                        settings: in_force.settings.clone(),
                        wire: in_force.wire,
                        why: compaction.why.clone(),
                        folder: Folder::Unrecorded,
                    }),
                }));
            }
        }
        let window = ActiveWindow::Compacted {
            entries,
            tail: cw.tail,
            header_before_tail: Arc::clone(&cw.header_before_tail),
        };
        let instruction = crate::compaction::summary_instruction(attempt, extra);
        let request = Self::build_window(
            window,
            Reading::new(images, Unreadable::Refuse).after(self.let_go),
        )?
        .request_ending_with(fields, &instruction)?;
        Ok(attempt.shaped(request))
    }

    pub(crate) fn sent_shape(&self, request: &ChatRequest) -> Option<SentShape> {
        if self.unsendable.is_some() {
            return None;
        }
        let mut items = Vec::with_capacity(request.messages().len());
        items.extend_from_slice(&self.marks);
        if request.messages().len() == self.marks.len().saturating_add(1)
            && let Some(last) = request.messages().last()
        {
            items.push(ItemMark {
                digest: request.digest(),
                bytes: Bytes::of_len(last.as_bytes().len()),
                role: ItemRole::User,
                has_reasoning: false,
            });
        }
        Some(self.build_shape(request.fields(), items))
    }

    pub(crate) fn sent_shape_from_fields(&self, fields: &RequestFields) -> Option<SentShape> {
        if self.unsendable.is_some() {
            return None;
        }
        let mut items = Vec::with_capacity(self.len());
        items.extend_from_slice(&self.marks);
        if !self.open.is_empty() {
            let open = WireMessage::user(&self.open_parts());
            let previous = self.marks.last().map_or(self.root, |mark| mark.digest);
            items.push(ItemMark {
                digest: previous.extend(open.as_bytes()),
                bytes: Bytes::of_len(open.as_bytes().len()),
                role: ItemRole::User,
                has_reasoning: false,
            });
        }
        Some(self.build_shape(fields, items))
    }

    #[inline(never)]
    fn build_shape(&self, fields: &RequestFields, items: Vec<ItemMark>) -> SentShape {
        SentShape {
            root: self.root,
            header_bytes: Bytes::of_len(self.header.as_bytes().len()),
            tools: self.tools_digest,
            settings: self.settings_digest,
            reasoning_rule: self.profile.reasoning,
            last_compaction: self.last_compaction,
            let_go: self.let_go,
            fields: FieldsShape::of(fields),
            items,
        }
    }

    #[must_use]
    pub fn digest_at(&self, len: usize) -> Option<PrefixDigest> {
        if self.unsendable.is_some() {
            return None;
        }
        match len.checked_sub(1) {
            None => Some(self.root),
            Some(at) if at < self.marks.len() => self.marks.get(at).map(|mark| mark.digest),
            Some(at) if at == self.marks.len() && !self.open.is_empty() => {
                let previous = self.marks.last().map_or(self.root, |mark| mark.digest);
                Some(previous.extend(WireMessage::user(&self.open_parts()).as_bytes()))
            }
            Some(_) => None,
        }
    }

    #[must_use]
    pub(crate) fn closed_len(&self) -> usize {
        self.marks.len()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.messages.len() + usize::from(!self.open.is_empty())
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[must_use]
    pub fn path(&self) -> &[Arc<Entry>] {
        &self.path
    }

    #[must_use]
    pub fn told(&self) -> &[Arc<Entry>] {
        self.path.get(self.told_from..).unwrap_or_default()
    }

    #[must_use]
    pub fn messages(&self) -> &[WireMessage] {
        &self.messages
    }

    #[must_use]
    pub fn profile(&self) -> WireProfile {
        self.profile
    }

    #[must_use]
    pub fn waiting(&self) -> Option<(EntryId, Vec<CallId>)> {
        self.calls
            .assistant()
            .map(|assistant| (assistant, self.calls.waiting().iter().cloned().collect()))
    }
}

fn check_compacted_window(
    entries: &[Arc<Entry>],
    tail: usize,
    header_before_tail: &Entry,
) -> Result<(), ProjectionError> {
    if header_before_tail.kind() != Kind::Header {
        return Err(ProjectionError::NoHeader);
    }
    if tail >= entries.len() {
        return Err(ProjectionError::NoHeader);
    }
    for entry in entries {
        if entry.kind().class() != Class::Path {
            return Err(ProjectionError::NotAPathEntry {
                id: entry.id,
                kind: entry.kind(),
            });
        }
    }
    for span in [
        entries.get(..tail).unwrap_or_default(),
        entries.get(tail..).unwrap_or_default(),
    ] {
        for (before, entry) in span.iter().zip(span.iter().skip(1)) {
            if entry.parent != Some(before.id) {
                return Err(ProjectionError::NotAnExtension {
                    id: entry.id,
                    parent: entry.parent,
                    tip: before.id,
                });
            }
        }
    }
    Ok(())
}

fn check_path(path: &[Arc<Entry>]) -> Result<(), ProjectionError> {
    let Some(root) = path.first() else {
        return Err(ProjectionError::NoHeader);
    };
    if root.kind() != Kind::Header || root.parent.is_some() {
        return Err(ProjectionError::NoHeader);
    }
    for (before, entry) in path.iter().zip(path.iter().skip(1)) {
        if entry.kind().class() != Class::Path {
            return Err(ProjectionError::NotAPathEntry {
                id: entry.id,
                kind: entry.kind(),
            });
        }
        if entry.parent != Some(before.id) {
            return Err(ProjectionError::NotAnExtension {
                id: entry.id,
                parent: entry.parent,
                tip: before.id,
            });
        }
    }
    Ok(())
}
