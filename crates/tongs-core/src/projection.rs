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
//! [`Projection`] holds each closed message's bytes, rendered once when the entry that closes it is pushed, and the
//! prefix chain over them, so a turn renders and hashes only its new messages. A trailing user message can still grow,
//! so it is rendered when a request is made. The path's entries are shared with the journal's tree (`Arc`), and a
//! request shares the message bytes: building one copies no history.
//!
//! The projection also holds the path to the rule that makes it sendable (design §3.3, guarantee 1): every call is
//! answered by exactly one `tool` entry, in call order, before the next `user`, `assistant` or `header`.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::Arc;

use crate::digest::PrefixDigest;
use crate::engine::CallId;
use crate::entry::{Class, Entry, EntryBody, Kind, Why};
use crate::ids::EntryId;
use crate::wire::{ChatRequest, RequestFields, WireHeader, WireMessage, WireProfile, WireVersion};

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
            }
            EntryBody::Header(_)
            | EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Assistant(_) => {
                if !self.waiting.is_empty() {
                    return Err(ProjectionError::UnansweredCalls {
                        at: entry.id,
                        calls: self.waiting.iter().cloned().collect(),
                    });
                }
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
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Policy(_) => {
                return Err(ProjectionError::NotAPathEntry {
                    id: entry.id,
                    kind: entry.kind(),
                });
            }
        }
        Ok(())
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

/// The projection of one path: its header, its closed messages with their prefix chain, and the trailing user run
/// that is still open.
#[derive(Clone, Debug)]
pub struct Projection {
    /// The path, root first; shared with the tree.
    path: Vec<Arc<Entry>>,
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
    /// The trailing user run, not yet closed: `user` entries, or C standing for its summary.
    open: Vec<Arc<Entry>>,
    /// The calls waiting for results.
    calls: OpenCalls,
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
        check_path(&path)?;
        let headers: Vec<usize> = (0..path.len())
            .filter(|&at| {
                path.get(at)
                    .is_some_and(|entry| entry.kind() == Kind::Header)
            })
            .collect();
        let last_header = headers.last().and_then(|&at| path.get(at));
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
            profile: h.wire,
            header,
            root,
            messages: Vec::with_capacity(path.len()),
            chain: Vec::with_capacity(path.len()),
            open: Vec::new(),
            calls: OpenCalls::default(),
            path: Vec::new(),
        };
        if !h.system.is_empty() {
            projection.close(WireMessage::system(&h.system));
        }

        let compaction =
            headers
                .iter()
                .rev()
                .find_map(|&at| match path.get(at).map(|entry| &entry.body) {
                    Some(EntryBody::Header(c)) => match &c.why {
                        Why::Compaction(compaction) => Some((at, compaction.tail_start)),
                        Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
                    },
                    _ => None,
                });
        // With a compaction C: its summary opens the run, then the kept tail before C, then what follows C.
        let (kept, rest): (&[Arc<Entry>], &[Arc<Entry>]) = if let Some((c, tail_start)) = compaction
        {
            let before = path.get(..c).unwrap_or_default();
            let Some(tail) = before.iter().position(|entry| entry.id == tail_start) else {
                let header = path.get(c).map_or(tail_start, |entry| entry.id);
                return Err(ProjectionError::TailStartOffPath { header, tail_start });
            };
            if let Some(summary) = path.get(c) {
                projection.calls.observe(summary)?;
                projection.open.push(Arc::clone(summary));
            }
            (
                before.get(tail..).unwrap_or_default(),
                path.get(c + 1..).unwrap_or_default(),
            )
        } else {
            (&[], path.get(1..).unwrap_or_default())
        };
        for entry in kept.iter().chain(rest) {
            projection.absorb(entry)?;
        }
        projection.path = path;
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
            let mut path = Vec::with_capacity(self.path.len() + 1);
            path.extend(self.path.iter().cloned());
            path.push(entry);
            *self = Self::new(path)?;
            return Ok(());
        }
        self.absorb(&entry)?;
        self.path.push(entry);
        Ok(())
    }

    /// Renders one entry of the projection's order: a user text joins the open run; an assistant or tool entry
    /// closes the run and renders its own message; a header (a break) adds no message.
    fn absorb(&mut self, entry: &Arc<Entry>) -> Result<(), ProjectionError> {
        self.calls.observe(entry)?;
        match &entry.body {
            EntryBody::User(_) | EntryBody::Command(_) => self.open.push(Arc::clone(entry)),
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
            }
            // A cut answer is an assistant message with what arrived of it, as an answer's is, and the person's note that
            // they stopped it, which opens the next user run and joins its text (design §3.4).
            EntryBody::Cut(cut) => {
                self.close_open();
                self.close(WireMessage::assistant(&cut.answer, self.profile.reasoning));
                self.open.push(Arc::clone(entry));
            }
            // `observe` refused every other kind but a header, which adds no message.
            EntryBody::Header(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Policy(_) => {}
        }
        Ok(())
    }

    /// Closes the open user run into one message.
    fn close_open(&mut self) {
        if !self.open.is_empty() {
            let message = WireMessage::user(&self.open_texts());
            self.open.clear();
            self.close(message);
        }
    }

    /// The open run's texts: a user entry's text, a person's command's note, or a compaction header's summary.
    fn open_texts(&self) -> Vec<Cow<'_, str>> {
        self.open
            .iter()
            .filter_map(|entry| match &entry.body {
                EntryBody::User(user) => Some(Cow::Borrowed(user.text.as_str())),
                EntryBody::Command(command) => Some(Cow::Owned(command.note())),
                EntryBody::Header(header) => match &header.why {
                    Why::Compaction(compaction) => Some(Cow::Borrowed(compaction.summary.as_str())),
                    Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
                },
                EntryBody::Cut(cut) => Some(Cow::Owned(cut.note())),
                EntryBody::Assistant(_)
                | EntryBody::Tool(_)
                | EntryBody::Partial(_)
                | EntryBody::Refused(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Engine(_)
                | EntryBody::Policy(_) => None,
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
        if !self.calls.waiting().is_empty() {
            return Err(ProjectionError::CallsPending {
                calls: self.calls.waiting().iter().cloned().collect(),
            });
        }
        let mut messages = Vec::with_capacity(self.messages.len() + 1);
        messages.extend(self.messages.iter().cloned());
        let mut digest = self.chain.last().copied().unwrap_or(self.root);
        let mut texts = self.open_texts();
        texts.extend(extra.map(Cow::Borrowed));
        if !texts.is_empty() {
            let open = WireMessage::user(&texts);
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

    /// The digest of the first `len` messages of the request this projection sends now (`len` 0 is `d₀`), or `None`
    /// past its end: a request of `len` messages with this digest is a whole-message prefix of this one (design §3.2).
    #[must_use]
    pub fn digest_at(&self, len: usize) -> Option<PrefixDigest> {
        match len.checked_sub(1) {
            None => Some(self.root),
            Some(at) if at < self.chain.len() => self.chain.get(at).copied(),
            Some(at) if at == self.chain.len() && !self.open.is_empty() => {
                let previous = self.chain.last().copied().unwrap_or(self.root);
                Some(previous.extend(WireMessage::user(&self.open_texts()).as_bytes()))
            }
            Some(_) => None,
        }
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
