//! The projection (design §3.4): the message list a path sends, kept incrementally.
//!
//! A request for a path sends the header fields and system text of the path's last `header` H, then the projection.
//! Let C be the path's last `header` whose `why` is a compaction (H itself or earlier). With C: C's summary as a user
//! message, the path entries from C's `tail_start` up to C, then every path entry after C. Without C: every path
//! entry from the root. A `header` adds no message, so a break other than compaction sends the whole history again
//! under the new header; only compaction leaves history out, and the journal keeps it.
//!
//! Consecutive user renders (a summary and the kept tail's first user entry, a context note, a command's note, a prompt
//! after a cut turn) merge into one user message, their texts joined by a blank line (D12).
//!
//! A tool's images never ride in its `tool` message, which carries text only (the vision design §b): the images of one
//! assistant turn's calls are emitted once, after the turn's last `tool` message, as the first parts of the next user
//! message, each preceded by the label its entry stored; a user entry that holds an image (an attachment) adds its text
//! and then the image. The next typed user entry joins that message as any user text does. A run with an image is
//! sent as an array of parts; a run without one is the string it always was, byte for byte.
//!
//! [`Projection`] holds each closed message's bytes, rendered once when the entry that closes it is pushed, and the
//! prefix chain over them, so a turn renders and hashes only its new messages. A trailing user message can still grow,
//! so it is rendered when a request is made. The path's entries are shared with the journal's tree (`Arc`), and a
//! request shares the message bytes: building one copies no history.
//!
//! The projection also holds the path to the rule that makes it sendable (design §3.3, guarantee 1): every call is
//! answered by exactly one `tool` entry, in call order, before the next `user`, `assistant` or `header`.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::compaction::{Cut, SummaryTry};
use crate::digest::PrefixDigest;
use crate::engine::CallId;
use crate::entry::{Class, Entry, EntryBody, Folder, HeaderEntry, Kind, Why};
use crate::ids::EntryId;
use crate::image::{
    BlobHash, ImageRef, ImageSource, ImageUnavailable, SentImage, ToolImage, Unavailability,
};
use crate::tree::ActiveWindow;
use crate::wire::{
    ChatRequest, RequestFields, UserPart, WireHeader, WireMessage, WireProfile, WireVersion,
};

/// A path this build cannot project, or an entry that does not extend the projected path.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProjectionError {
    /// The path is empty or does not start at a `header`.
    #[error(
        "no_header: the path does not start at a header — project a path from the journal's root"
    )]
    NoHeader,
    /// An entry on the path is not a path entry.
    #[error(
        "not_a_path_entry: entry {id} is a {kind}, which is never on a path — project path entries only"
    )]
    NotAPathEntry {
        /// The entry.
        id: EntryId,
        /// Its kind.
        kind: Kind,
    },
    /// An entry whose parent is not the entry before it on the path.
    #[error(
        "not_an_extension: entry {id} hangs off {parent:?}, not the path's last entry {tip} — project the path it \
             is on"
    )]
    NotAnExtension {
        /// The entry.
        id: EntryId,
        /// Its parent.
        parent: Option<EntryId>,
        /// The path's last entry.
        tip: EntryId,
    },
    /// A compaction header whose kept tail does not start on the path before it.
    #[error(
        "tail_start_off_path: compaction {header} keeps a tail from {tail_start}, which is not on the path before \
             it — the journal is damaged; branch from before the compaction"
    )]
    TailStartOffPath {
        /// The compaction header.
        header: EntryId,
        /// Its `tail_start`.
        tail_start: EntryId,
    },
    /// A `user`, `assistant` or `header` entry that follows calls not yet answered.
    #[error(
        "unanswered_calls: entry {at} follows calls {calls:?} that have no tool entry — repair the journal \
             (reopen the session)"
    )]
    UnansweredCalls {
        /// The entry that came too early.
        at: EntryId,
        /// The calls still unanswered, in call order.
        calls: Vec<CallId>,
    },
    /// A `tool` entry that does not answer the next unanswered call.
    #[error(
        "unexpected_tool: tool entry {id} answers `{call}`, which is not the next call waiting for a result — \
             the journal is damaged; restore it from a copy"
    )]
    UnexpectedTool {
        /// The tool entry.
        id: EntryId,
        /// The call it names.
        call: CallId,
    },
    /// A request asked for while calls wait for their results.
    #[error(
        "calls_pending: calls {calls:?} have no tool entry yet, so the path cannot be sent — answer them first"
    )]
    CallsPending {
        /// The calls still unanswered, in call order.
        calls: Vec<CallId>,
    },
    /// An entry names an image whose bytes cannot be had, so a request that carries it cannot be built.
    #[error(
        "image_unavailable: entry {entry}'s image {sha256} is {why} — a path that holds it cannot be sent; {}",
        why.next_step()
    )]
    ImageUnavailable {
        /// The entry that names the image.
        entry: EntryId,
        /// The image's hash.
        sha256: BlobHash,
        /// Whether no bytes were found, the bytes found are not the hash's, or the request's images are over the bound.
        why: Unavailability,
    },
    /// A header whose wire version this build does not render.
    #[error(
        "unsupported_wire: the header asks for wire {version}; this build renders v1 — upgrade tongs"
    )]
    UnsupportedWire {
        /// The header's version.
        version: WireVersion,
    },
}

/// The calls of the last assistant entry still waiting for their `tool` entries, in call order: the check behind
/// guarantee 1, shared by the projection and the journal's repair.
#[derive(Clone, Debug, Default)]
pub(crate) struct OpenCalls {
    /// The assistant entry whose calls these are.
    assistant: Option<EntryId>,
    /// Its calls without a `tool` entry yet.
    waiting: VecDeque<CallId>,
    /// The images the answered calls' `tool` entries recorded, in call order, until the turn's last call is answered:
    /// that entry releases them ([`OpenCalls::release`]) to be sent once, after the turn's last tool message. The one
    /// owner of "images waiting": no other field of the projection says so.
    shown: Vec<ToolImage>,
}

impl OpenCalls {
    /// Takes the next path entry, refusing one that breaks guarantee 1. On an error nothing changed.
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
                // Released by the entry that answered the last call, or none were recorded.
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

    /// Takes the images the turn's `tool` entries recorded, once its last call is answered: what the entry just
    /// observed releases. Nothing while a call still waits, and nothing the second time.
    pub(crate) fn release(&mut self) -> Vec<ToolImage> {
        if self.waiting.is_empty() {
            std::mem::take(&mut self.shown)
        } else {
            Vec::new()
        }
    }

    /// The assistant entry whose calls wait, when some do.
    pub(crate) fn assistant(&self) -> Option<EntryId> {
        self.assistant.filter(|_| !self.waiting.is_empty())
    }

    /// The calls waiting for a result, in call order.
    pub(crate) fn waiting(&self) -> &VecDeque<CallId> {
        &self.waiting
    }
}

/// The last compaction on `path`: where its header is and the entry its kept tail starts at.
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

/// The entries of `path` a request built from it renders: from the last compaction's kept tail onward (after the turn's
/// opening, for a compaction that kept a round), and all of it when there is no compaction. Those before the cut are in
/// the journal and not in the request, so their images are neither sent nor held.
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

/// Window boundaries kept when [`Projection::path`] was trimmed to the last compaction's live span so entries
/// before the cut are not pinned in memory.
#[derive(Clone, Debug)]
struct CompactedWindow {
    /// Index in `Projection::path` where the last compaction's `tail_start` stands (`path[..tail]` is the turn's
    /// opening for a round compaction, empty for a turn compaction).
    tail: usize,
    /// The last `Header` entry on the full path before `tail_start`, retained only so a later compaction whose cut
    /// falls inside this compaction's kept span can carry the header fields in force at that cut.
    header_before_tail: Arc<Entry>,
}

/// The projection of one path: its header, its closed messages with their prefix chain, and the trailing user run
/// that is still open.
#[derive(Clone, Debug)]
pub struct Projection {
    /// The active path's live window: from root before any compaction, or `[opening..., tail_start.., C, after_C..]`
    /// after compaction so pre-compaction entries are not retained in memory.
    path: Vec<Arc<Entry>>,
    /// Present when `path` has been trimmed to a compaction's live window.
    compacted: Option<CompactedWindow>,
    /// H's wire profile.
    profile: WireProfile,
    /// H's tools and settings, as sent.
    header: WireHeader,
    /// `d₀` of `header` under `profile.version`.
    root: PrefixDigest,
    /// The closed messages, system message first; each rendered once.
    messages: Vec<WireMessage>,
    /// `chain[i]` is the digest after `messages[..=i]`.
    chain: Vec<PrefixDigest>,
    /// The trailing user run, not yet closed: `user` entries, or C standing for its summary, and the images of the
    /// turn's tool calls and of attachments.
    open: Vec<Piece>,
    /// The calls waiting for results.
    calls: OpenCalls,
    /// The first image on the path whose bytes could not be had, in a projection opened leniently
    /// ([`Projection::open`]): the messages hold the path without it, and no request is built from them.
    unsendable: Option<Lost>,
    /// The images the request carries: how many, and the entry at which the first joined it.
    images: PathImages,
    /// Where in `path` the entries the model is told of begin: after the root, or 0 once trimmed to a compaction.
    told_from: usize,
}

/// The images a projection sends: what the engine must take for the request to be answered, and what the chat's
/// compaction policy counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathImages {
    /// How many images the request carries.
    pub count: usize,
    /// The entry at which the first one joined the request (a user entry that holds it, or the `tool` entry that
    /// answered the last call of the turn that made it): a branch before it has none, and `None` when there are none.
    pub first: Option<EntryId>,
}

/// One piece of the trailing user run.
#[derive(Clone, Debug)]
enum Piece {
    /// A `user` entry's text, or a compaction header's summary.
    Entry(Arc<Entry>),
    /// The label a tool's image was stored with, read before it.
    Label(String),
    /// The note of a person's command (`!cmd`), of a cut turn, or a context note (`note` entry: the place, an
    /// unattended or attended run, the turn limit), rendered once when the entry was taken in: what the model reads for
    /// it, as its own text. The one mechanism of every note, so each joins the user run the same way.
    Note(String),
    /// An image whose bytes were checked against their hash.
    Image(SentImage),
}

/// An image the path names and cannot send.
#[derive(Clone, Copy, Debug)]
struct Lost {
    /// The entry that names it.
    entry: EntryId,
    /// What could not be had.
    image: ImageUnavailable,
}

impl Lost {
    /// The refusal a request or a push answers with.
    const fn error(self) -> ProjectionError {
        ProjectionError::ImageUnavailable {
            entry: self.entry,
            sha256: self.image.sha256,
            why: self.image.why,
        }
    }
}

/// What to do with an image whose bytes cannot be had.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unreadable {
    /// Refuse the entry: a path being extended is sendable or the entry is not added.
    Refuse,
    /// Note the first one and go on without it: a path opened from a journal that holds one still opens, and is not
    /// sent.
    Note,
}

impl Projection {
    /// Projects `path` (root first) from scratch.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::NoHeader`] when it does not start at a header; [`ProjectionError::NotAPathEntry`] and
    /// [`ProjectionError::NotAnExtension`] when it is not a path; [`ProjectionError::TailStartOffPath`];
    /// [`ProjectionError::UnsupportedWire`]; [`ProjectionError::UnansweredCalls`] and
    /// [`ProjectionError::UnexpectedTool`] when it breaks guarantee 1.
    pub fn new(path: Vec<Arc<Entry>>) -> Result<Self, ProjectionError> {
        Self::build(path, &ImageSource::new(), Unreadable::Refuse)
    }

    /// Projects `path` (root first) from scratch, with the bytes of the images it names in `images`.
    ///
    /// # Errors
    ///
    /// The errors of [`Projection::new`]; [`ProjectionError::ImageUnavailable`] for an image whose bytes `images` does
    /// not hold whole.
    pub fn with_images(
        path: Vec<Arc<Entry>>,
        images: &ImageSource,
    ) -> Result<Self, ProjectionError> {
        Self::build(path, images, Unreadable::Refuse)
    }

    /// Projects `path` (root first) from scratch as a journal's active path is: an image whose bytes cannot be had
    /// does not refuse the path. The projection opens without it, [`Projection::request`] and
    /// [`Projection::sendable`] name the first such image, and every other way of reading the projection works, so a
    /// session whose blob is missing still opens, and a branch from before the entry that names it still sends.
    ///
    /// # Errors
    ///
    /// The errors of [`Projection::new`].
    pub fn open(path: Vec<Arc<Entry>>, images: &ImageSource) -> Result<Self, ProjectionError> {
        Self::build(path, images, Unreadable::Note)
    }

    /// Projects an already-windowed path leniently, as [`Projection::open`] does.
    pub(crate) fn open_window(
        window: ActiveWindow,
        images: &ImageSource,
    ) -> Result<Self, ProjectionError> {
        Self::build_window(window, images, Unreadable::Note)
    }

    /// Projects an already-windowed path strictly, as [`Projection::with_images`] does.
    pub(crate) fn with_images_window(
        window: ActiveWindow,
        images: &ImageSource,
    ) -> Result<Self, ProjectionError> {
        Self::build_window(window, images, Unreadable::Refuse)
    }

    /// Projects `window` with `images` under `unreadable`.
    fn build_window(
        window: ActiveWindow,
        images: &ImageSource,
        unreadable: Unreadable,
    ) -> Result<Self, ProjectionError> {
        match window {
            ActiveWindow::Full(path) => Self::build(path, images, unreadable),
            ActiveWindow::Compacted {
                entries,
                tail,
                header_before_tail,
            } => Self::build_compacted(entries, tail, header_before_tail, images, unreadable),
        }
    }

    /// Initializes an empty projection from `entries`'s last `Header` entry.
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
        let mut projection = Self {
            path: Vec::new(),
            compacted,
            profile: h.wire,
            header,
            root,
            messages: Vec::with_capacity(entries.len()),
            chain: Vec::with_capacity(entries.len()),
            open: Vec::new(),
            calls: OpenCalls::default(),
            unsendable: None,
            images: PathImages::default(),
            told_from,
        };
        if !h.system.is_empty() {
            projection.close(WireMessage::system(&h.system));
        }
        Ok(projection)
    }

    /// [`Projection::new`] with the images and what to do with one that cannot be had.
    #[inline(never)]
    fn build(
        path: Vec<Arc<Entry>>,
        images: &ImageSource,
        unreadable: Unreadable,
    ) -> Result<Self, ProjectionError> {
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
            return Self::build_compacted(
                trimmed,
                opening.len(),
                header_before_tail,
                images,
                unreadable,
            );
        }

        let mut projection = Self::init_from(&path, None, 1)?;
        for entry in path.get(1..).unwrap_or_default() {
            projection.absorb(entry, images, unreadable)?;
        }
        projection.path = path;
        Ok(projection)
    }

    /// Projects a compacted live window `[opening..., tail_start.., C, after_C..]`.
    #[inline(never)]
    fn build_compacted(
        entries: Vec<Arc<Entry>>,
        tail: usize,
        header_before_tail: Arc<Entry>,
        images: &ImageSource,
        unreadable: Unreadable,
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
        for entry in entries.get(..tail).unwrap_or_default() {
            projection.absorb(entry, images, unreadable)?;
        }
        if let Some(summary) = entries.get(c) {
            projection.calls.observe(summary)?;
            projection.open.push(Piece::Entry(Arc::clone(summary)));
        }
        let kept = entries.get(tail..c).unwrap_or_default();
        let rest = entries.get(c + 1..).unwrap_or_default();
        for entry in kept.iter().chain(rest) {
            projection.absorb(entry, images, unreadable)?;
        }
        projection.path = entries;
        Ok(projection)
    }

    /// Extends the projection by the path's next entry. A `header` projects the longer path again (a break changes
    /// what every message is sent under); any other entry renders at most one message and hashes it.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::NotAPathEntry`]; [`ProjectionError::NotAnExtension`] when its parent is not the path's
    /// last entry; the errors of [`Projection::new`] for a header; [`ProjectionError::UnansweredCalls`] and
    /// [`ProjectionError::UnexpectedTool`]. On an error the projection is unchanged.
    pub fn push(&mut self, entry: Arc<Entry>) -> Result<(), ProjectionError> {
        self.push_with(entry, &ImageSource::new())
    }

    /// [`Projection::push`] for a path whose images' bytes are in `images`.
    ///
    /// # Errors
    ///
    /// The errors of [`Projection::push`]; [`ProjectionError::ImageUnavailable`] when the entry names an image whose
    /// bytes `images` does not hold whole (the projection is unchanged).
    pub fn push_with(
        &mut self,
        entry: Arc<Entry>,
        images: &ImageSource,
    ) -> Result<(), ProjectionError> {
        // A path opened leniently stays so across a header: its older images are as lost as they were.
        let unreadable = if entry.kind() == Kind::Header && self.unsendable.is_some() {
            Unreadable::Note
        } else {
            Unreadable::Refuse
        };
        self.push_as(entry, images, unreadable)
    }

    /// [`Projection::push_with`] as [`Projection::open`] projects: an image whose bytes cannot be had does not refuse
    /// the entry. The projection takes it without the image, [`Projection::sendable`] names it, and no request is built
    /// from it. For a walk over paths whose images are not all held (the switch prices of every branch).
    ///
    /// # Errors
    ///
    /// The errors of [`Projection::push`]; never [`ProjectionError::ImageUnavailable`].
    pub fn push_open(
        &mut self,
        entry: Arc<Entry>,
        images: &ImageSource,
    ) -> Result<(), ProjectionError> {
        self.push_as(entry, images, Unreadable::Note)
    }

    /// Extends the projection by `entry`, taking an image that cannot be had as `unreadable` says.
    fn push_as(
        &mut self,
        entry: Arc<Entry>,
        images: &ImageSource,
        unreadable: Unreadable,
    ) -> Result<(), ProjectionError> {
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
                    *self = Self::build_compacted(
                        trimmed,
                        opening.len(),
                        header_before_tail,
                        images,
                        unreadable,
                    )?;
                    return Ok(());
                }
                let mut entries = Vec::with_capacity(self.path.len() + 1);
                entries.extend(self.path.iter().cloned());
                entries.push(entry);
                *self = Self::build_compacted(
                    entries,
                    cw.tail,
                    Arc::clone(&cw.header_before_tail),
                    images,
                    unreadable,
                )?;
                return Ok(());
            }
            let mut path = Vec::with_capacity(self.path.len() + 1);
            path.extend(self.path.iter().cloned());
            path.push(entry);
            *self = Self::build(path, images, unreadable)?;
            return Ok(());
        }
        self.absorb(&entry, images, unreadable)?;
        self.path.push(entry);
        Ok(())
    }

    /// Renders one entry of the projection's order: a user text joins the open run, with its image when it holds
    /// one; an assistant or tool entry closes the run and renders its own message, and the tool entry that answers the
    /// turn's last call then opens a run with the turn's images; a header (a break) adds no message. Every image is
    /// resolved before anything changes, so a refused entry leaves the projection as it was.
    fn absorb(
        &mut self,
        entry: &Arc<Entry>,
        images: &ImageSource,
        unreadable: Unreadable,
    ) -> Result<(), ProjectionError> {
        let mut calls = self.calls.clone();
        calls.observe(entry)?;
        let mut pieces = Vec::new();
        let mut lost = None;
        let mut resolve = |image: &ImageRef| match images.verified(image) {
            Ok(sent) => Ok(Some(sent)),
            Err(image) => match unreadable {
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
        match &entry.body {
            EntryBody::User(user) => {
                pieces.push(Piece::Entry(Arc::clone(entry)));
                if let Some(sent) = user.image.as_ref().map(&mut resolve).transpose()?.flatten() {
                    pieces.push(Piece::Image(sent));
                }
            }
            // A person's command, a context note, and a hook's text are rendered once, here, into the text the model
            // reads (design §3.4).
            EntryBody::Command(command) => pieces.push(Piece::Note(command.note())),
            EntryBody::Note(note) => pieces.push(Piece::Note(note.text.clone())),
            EntryBody::Hook(hook) => pieces.push(Piece::Note(hook.text.clone())),
            EntryBody::Tool(_) => {
                for shown in calls.release() {
                    if let Some(sent) = resolve(&shown.image())? {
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

        self.calls = calls;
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
                self.close(WireMessage::assistant(
                    &assistant.answer,
                    self.profile.reasoning,
                ));
            }
            EntryBody::Tool(tool) => {
                self.close_open();
                self.close(WireMessage::tool(&tool.call, &tool.result));
                self.open.extend(pieces);
            }
            // A cut answer is an assistant message with what arrived of it, as an answer's is, and the person's note that
            // they stopped it, which opens the next user run and joins its text (design §3.4).
            EntryBody::Cut(cut) => {
                self.close_open();
                self.close(WireMessage::assistant(&cut.answer, self.profile.reasoning));
                self.open.push(Piece::Note(cut.note()));
            }
            // `observe` refused every other kind but a header, which adds no message.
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

    /// Closes the open user run into one message.
    fn close_open(&mut self) {
        if !self.open.is_empty() {
            let message = WireMessage::user(&self.open_parts());
            self.open.clear();
            self.close(message);
        }
    }

    /// The open run's parts in order: a user entry's text, or a compaction header's summary; a label; a note; an image.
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

    /// Adds a closed message and its chain value.
    fn close(&mut self, message: WireMessage) {
        let previous = self.chain.last().copied().unwrap_or(self.root);
        self.chain.push(previous.extend(message.as_bytes()));
        self.messages.push(message);
    }

    /// The path's last entry.
    fn tip(&self) -> EntryId {
        self.path.last().map_or(self.root_id(), |entry| entry.id)
    }

    /// The root's id (the path always has one once built).
    fn root_id(&self) -> EntryId {
        self.path
            .first()
            .map_or(EntryId::from_bytes([0; 16]), |root| root.id)
    }

    /// The request this path sends with `fields`: the closed messages (shared, not copied), the open user run
    /// rendered now, and the digest extended over it.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::CallsPending`] when calls wait for results: such a path is not sendable.
    pub fn request(&self, fields: RequestFields) -> Result<ChatRequest, ProjectionError> {
        self.request_with(fields, None)
    }

    /// The request this path sends with `fields`, ending with one more user text, `instruction`: a compaction's
    /// summary request (design §8) is the projection and an instruction after it, so it is a prefix hit on an engine
    /// that reuses. The text joins the open user run as any user text does (design §3.4, D12), and nothing is written
    /// to the path.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::CallsPending`] when calls wait for results.
    pub fn request_ending_with(
        &self,
        fields: RequestFields,
        instruction: &str,
    ) -> Result<ChatRequest, ProjectionError> {
        self.request_with(fields, Some(instruction))
    }

    /// [`Projection::request`], with the user text `extra` after the open run when there is one.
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
        let mut digest = self.chain.last().copied().unwrap_or(self.root);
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

    /// Whether the path can be sent as far as its images go.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::ImageUnavailable`] naming the first entry whose image's bytes could not be had, in a
    /// projection that was opened leniently ([`Projection::open`]); every other projection is sendable in this respect.
    pub fn sendable(&self) -> Result<(), ProjectionError> {
        self.unsendable.map_or(Ok(()), |lost| Err(lost.error()))
    }

    /// The images the request this projection sends carries, with the entry at which the first joined it.
    #[must_use]
    pub const fn images(&self) -> PathImages {
        self.images
    }

    /// The summary request for compaction `cut` on this projection (handling both full and compacted-window paths so
    /// the request is byte-identical to [`Cut::request_asking`] on the un-shed full path).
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
        let request =
            Self::with_images_window(window, images)?.request_ending_with(fields, &instruction)?;
        Ok(attempt.shaped(request))
    }

    /// Every prefix digest of the request this projection sends now (`d₀` through its final message), or empty when
    /// the path cannot be sent (holds an unavailable image).
    pub(crate) fn prefix_chain(&self) -> Vec<PrefixDigest> {
        if self.unsendable.is_some() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.len() + 1);
        out.push(self.root);
        out.extend_from_slice(&self.chain);
        if !self.open.is_empty() {
            let previous = self.chain.last().copied().unwrap_or(self.root);
            out.push(previous.extend(WireMessage::user(&self.open_parts()).as_bytes()));
        }
        out
    }

    /// The digest of the first `len` messages of the request this projection sends now (`len` 0 is `d₀`), or `None`
    /// past its end, or when the path holds an image that cannot be sent (no request is built from it): a request of
    /// `len` messages with this digest is a whole-message prefix of this one (design §3.2).
    #[must_use]
    pub fn digest_at(&self, len: usize) -> Option<PrefixDigest> {
        if self.unsendable.is_some() {
            return None;
        }
        match len.checked_sub(1) {
            None => Some(self.root),
            Some(at) if at < self.chain.len() => self.chain.get(at).copied(),
            Some(at) if at == self.chain.len() && !self.open.is_empty() => {
                let previous = self.chain.last().copied().unwrap_or(self.root);
                Some(previous.extend(WireMessage::user(&self.open_parts()).as_bytes()))
            }
            Some(_) => None,
        }
    }

    /// The number of closed (immutable) messages whose digests in the chain can no longer change.
    #[must_use]
    pub(crate) fn closed_len(&self) -> usize {
        self.chain.len()
    }

    /// The number of messages the request would send now, the system message included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.messages.len() + usize::from(!self.open.is_empty())
    }

    /// Whether the request would send no message at all (no system text and nothing on the path yet).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The path, root first.
    #[must_use]
    pub fn path(&self) -> &[Arc<Entry>] {
        &self.path
    }

    /// The entries of the path the model is told of, in order: all after the root, or with a compaction the kept tail
    /// and what follows the compaction's header. What the summary stands for is not among them, so a note it covers is
    /// not one the model reads any more.
    #[must_use]
    pub fn told(&self) -> &[Arc<Entry>] {
        self.path.get(self.told_from..).unwrap_or_default()
    }

    /// The closed messages, system message first, as every later request sends them.
    #[must_use]
    pub fn messages(&self) -> &[WireMessage] {
        &self.messages
    }

    /// The wire profile of the path's last header.
    #[must_use]
    pub fn profile(&self) -> WireProfile {
        self.profile
    }

    /// The calls waiting for their `tool` entries, in call order, and the assistant entry that made them.
    #[must_use]
    pub fn waiting(&self) -> Option<(EntryId, Vec<CallId>)> {
        self.calls
            .assistant()
            .map(|assistant| (assistant, self.calls.waiting().iter().cloned().collect()))
    }
}

/// Checks that a compacted live window holds valid path entries linked contiguously within `opening` and within `tail`.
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

/// Checks that `path` starts at a header and each entry is a path entry hanging off the one before.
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
