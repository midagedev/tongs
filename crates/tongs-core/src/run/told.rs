//! What the model is told of by the notes on the path it reads (design §7.6): the host decides which notes are due from
//! this, and from the run's own facts, never from a flag it keeps.
//!
//! The path is what a request sends: everything after the root, or with a compaction the kept tail and what follows
//! its header ([`crate::projection::Projection::told`]). A note the summary stands for is not one the model reads any
//! more, so it is not one the path holds here.

use std::sync::Arc;

use crate::entry::{Entry, EntryBody, NoteKind};

/// The notes on the path a request sends, in path order, and whether anyone has spoken on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathNotes {
    /// The kind of each `note` entry, in path order.
    kinds: Vec<NoteKind>,
    /// Whether the path holds a `user` entry: a person's message, an attachment or a retry's note.
    asked: bool,
}

impl PathNotes {
    /// What `told`, the entries a request sends in order, holds.
    #[must_use]
    pub fn of(told: &[Arc<Entry>]) -> Self {
        let mut notes = Self::default();
        for entry in told {
            match &entry.body {
                EntryBody::Note(note) => notes.kinds.push(note.note),
                EntryBody::User(_) => notes.asked = true,
                EntryBody::Header(_)
                | EntryBody::Assistant(_)
                | EntryBody::Tool(_)
                | EntryBody::Command(_)
                | EntryBody::Cut(_)
                | EntryBody::Hook(_)
                | EntryBody::Partial(_)
                | EntryBody::Refused(_)
                | EntryBody::Empty(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Policy(_)
                | EntryBody::Engine(_)
                | EntryBody::Inbox(_)
                | EntryBody::Todo(_)
                | EntryBody::HookEffect(_) => {}
            }
        }
        notes
    }

    /// Whether the path holds a note of `kind`.
    #[must_use]
    pub fn has(&self, kind: NoteKind) -> bool {
        self.kinds.contains(&kind)
    }

    /// The last note on the path whose kind is one of `kinds`, if any.
    #[must_use]
    pub fn last_of(&self, kinds: &[NoteKind]) -> Option<NoteKind> {
        self.kinds
            .iter()
            .rev()
            .find(|held| kinds.contains(held))
            .copied()
    }

    /// Whether anyone has spoken on the path: it holds a `user` entry.
    #[must_use]
    pub const fn asked(&self) -> bool {
        self.asked
    }
}

#[cfg(test)]
mod tests;
