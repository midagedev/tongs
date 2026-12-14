use std::sync::Arc;

use crate::entry::{Entry, EntryBody, NoteKind};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathNotes {
    kinds: Vec<NoteKind>,
    asked: bool,
}

impl PathNotes {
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

    #[must_use]
    pub fn has(&self, kind: NoteKind) -> bool {
        self.kinds.contains(&kind)
    }

    #[must_use]
    pub fn last_of(&self, kinds: &[NoteKind]) -> Option<NoteKind> {
        self.kinds
            .iter()
            .rev()
            .find(|held| kinds.contains(held))
            .copied()
    }

    #[must_use]
    pub const fn asked(&self) -> bool {
        self.asked
    }
}

#[cfg(test)]
mod tests;
