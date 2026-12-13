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
//! A branch and a switch (design §6.1) are each one `head` entry: a branch names a new head at any path entry where the
//! conversation stands whole ([`Tree::is_branch_point`]); a switch names an existing head at its entry. Neither
//! rewrites a byte. The journal refuses a `head` entry while calls on the active path wait (a repair answers only the
//! active path's calls), so every head but the active one is whole, and a repair keeps the active one so.
//! [`TreeView`] is the tree for a person: each path entry with its label, turn, waiting calls and token count, the
//! heads, and the resume card ([`SessionCard`]).

mod view;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::engine::CallId;
use crate::entry::{Class, EngineEntry, Entry, EntryBody, HeadName, Kind};
use crate::ids::EntryId;
use crate::image::{BlobHash, ImageSource};
use crate::projection::OpenCalls;
use crate::units::Bytes;

pub(crate) use view::opens_turn;
pub use view::{Calls, HeadView, Listed, Node, SessionCard, TreeView, title_of};

/// An entry that breaks a rule of the tree. `line` counts entries from 1, which is the journal's line number.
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
}

/// A journal's entries, linked by parent, with its heads. Entries are shared (`Arc`): the tree, a projection and an
/// event hold the same allocation.
#[derive(Clone, Debug)]
pub struct Tree {
    /// Every entry, in journal order.
    entries: Vec<Arc<Entry>>,
    /// Each id's place in `entries` (lookups only, never iterated: R23).
    index: HashMap<EntryId, usize>,
    /// Each head's entry.
    heads: BTreeMap<HeadName, EntryId>,
    /// The head the next turn appends at.
    active: HeadName,
    /// The active head's entry, `heads[active]`, kept beside it so reading it cannot fail.
    tip: EntryId,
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
        Self::with_capacity(root, 1)
    }

    /// Creates a tree starting at `root`, pre-sizing its entry storage for `capacity` lines.
    ///
    /// # Errors
    ///
    /// [`TreeError::BadRoot`] for any other entry.
    pub(crate) fn with_capacity(root: Arc<Entry>, capacity: usize) -> Result<Self, TreeError> {
        if root.kind() != Kind::Header || root.parent.is_some() {
            return Err(TreeError::BadRoot {
                line: 1,
                kind: root.kind(),
                parent: root.parent,
            });
        }
        let mut heads = BTreeMap::new();
        heads.insert(HeadName::main(), root.id);
        let cap = capacity.max(1);
        let mut index = HashMap::with_capacity(cap);
        index.insert(root.id, 0);
        let mut entries = Vec::with_capacity(cap);
        let tip = root.id;
        entries.push(root);
        Ok(Self {
            index,
            tip,
            entries,
            heads,
            active: HeadName::main(),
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
        let Some(parent_entry) = self.get(parent) else {
            return Err(TreeError::UnknownParent {
                line,
                id: entry.id,
                parent,
            });
        };
        if parent_entry.kind().class() != Class::Path {
            return Err(TreeError::ParentOffPath {
                line,
                id: entry.id,
                parent,
                parent_kind: parent_entry.kind(),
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
                .get(move_to.to)
                .is_some_and(|target| target.kind().class() == Class::Path);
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
        self.check(&entry)?;
        if let EntryBody::Head(move_to) = &entry.body {
            self.heads.insert(move_to.name.clone(), move_to.to);
            self.active = move_to.name.clone();
            self.tip = move_to.to;
        } else if entry.kind().class() == Class::Path && entry.parent == Some(self.tip) {
            self.heads.insert(self.active.clone(), entry.id);
            self.tip = entry.id;
        }
        self.index.insert(entry.id, self.entries.len());
        self.entries.push(entry);
        Ok(())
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
    /// session's blob directory may hold, and a blob outside this is an orphan.
    #[must_use]
    pub fn image_hashes(&self) -> Vec<BlobHash> {
        hashes_of(&self.entries)
    }

    /// The line number the next entry would have.
    fn next_line(&self) -> u64 {
        u64::try_from(self.entries.len()).map_or(u64::MAX, |n| n.saturating_add(1))
    }

    /// The entry with this id.
    #[must_use]
    pub fn get(&self, id: EntryId) -> Option<&Arc<Entry>> {
        self.index.get(&id).and_then(|&at| self.entries.get(at))
    }

    /// Every entry, in journal order.
    #[must_use]
    pub fn entries(&self) -> &[Arc<Entry>] {
        &self.entries
    }

    /// The last `engine` entry in journal order: the engine the chat left the session on, or `None` for a session
    /// that was never moved (its engine is then the one its start chose).
    #[must_use]
    pub fn engine_entry(&self) -> Option<&EngineEntry> {
        self.entries.iter().rev().find_map(|entry| {
            if let EntryBody::Engine(engine) = &entry.body {
                Some(engine)
            } else {
                None
            }
        })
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

    /// The path from the root to the active head's entry, root first.
    #[must_use]
    pub fn path(&self) -> Vec<Arc<Entry>> {
        self.path_to(self.active_entry()).unwrap_or_default()
    }

    /// The path from the root to `id`, root first; `None` when no entry has that id.
    #[must_use]
    pub fn path_to(&self, id: EntryId) -> Option<Vec<Arc<Entry>>> {
        let mut path = Vec::new();
        let mut next = Some(id);
        while let Some(at) = next {
            let entry = self.get(at)?;
            path.push(Arc::clone(entry));
            next = entry.parent;
        }
        path.reverse();
        Some(path)
    }

    /// Whether a `started` entry marks call `call` of the assistant entry `entry` (design §6.2).
    #[must_use]
    pub fn started(&self, entry: EntryId, call: &CallId) -> bool {
        self.entries.iter().any(|written| {
            matches!(&written.body, EntryBody::Started(mark) if mark.entry == entry && mark.call == *call)
        })
    }

    /// The entry head `name` names, when the tree has that head.
    #[must_use]
    pub fn head(&self, name: &HeadName) -> Option<EntryId> {
        self.heads.get(name).copied()
    }

    /// The path of head `name`, root first: what a request on that head projects (design §3.4); `None` when the tree
    /// has no such head.
    #[must_use]
    pub fn head_path(&self, name: &HeadName) -> Option<Vec<Arc<Entry>>> {
        self.path_to(self.head(name)?)
    }

    /// Whether `at` is a place to branch from (design §6.1): a path entry where the conversation stands whole, so no
    /// call on its path waits for a result. That is a `header`, a `user` entry, an `assistant` entry without calls, or
    /// the `tool` entry answering its turn's last call. `false` for an id the tree does not hold.
    #[must_use]
    pub fn is_branch_point(&self, at: EntryId) -> bool {
        let Some(path) = self.path_to(at) else {
            return false;
        };
        let mut calls = OpenCalls::default();
        path.iter().all(|entry| calls.observe(entry).is_ok()) && calls.waiting().is_empty()
    }

    /// Where an edit of user entry `user` branches from (edit-and-resend): the entry before the user run `user` is
    /// in, so the edited text replaces the whole prompt. `None` when `user` is not a `user` entry.
    #[must_use]
    pub fn edit_point(&self, user: EntryId) -> Option<EntryId> {
        let mut at = self.get(user).filter(|entry| entry.kind() == Kind::User)?;
        loop {
            let parent = self.get(at.parent?)?;
            if parent.kind() != Kind::User {
                return Some(parent.id);
            }
            at = parent;
        }
    }

    /// Where a retry of assistant entry `answer` branches from: the entry its request ended at, so `resume_run` there
    /// sends that request again. `None` when `answer` is not an `assistant` entry.
    #[must_use]
    pub fn retry_point(&self, answer: EntryId) -> Option<EntryId> {
        self.get(answer)
            .filter(|entry| entry.kind() == Kind::Assistant)?
            .parent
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
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::Policy(_) => Vec::new(),
        })
        .collect()
}
