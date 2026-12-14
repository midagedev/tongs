use super::Offset;
use crate::entry::{Entry, EntryBody, InboxEvent, InboxPath};
use crate::tree::Tree;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    Unattached,
    Attached { path: InboxPath, offset: Offset },
}

enum Placing<'a> {
    Attached { path: &'a InboxPath, offset: Offset },
    Read(Offset),
}

impl Placing<'_> {
    const fn offset(&self) -> Offset {
        match self {
            Self::Attached { offset, .. } | Self::Read(offset) => *offset,
        }
    }
}

fn placing(entry: &Entry) -> Option<Placing<'_>> {
    match &entry.body {
        EntryBody::Inbox(record) => match &record.event {
            InboxEvent::Attached { path, offset } => Some(Placing::Attached {
                path,
                offset: *offset,
            }),
            InboxEvent::Refused { offset, .. } => Some(Placing::Read(*offset)),
        },
        EntryBody::Note(note) => note.mail.as_ref().map(|mail| Placing::Read(mail.offset)),
        EntryBody::Header(_)
        | EntryBody::User(_)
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
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_) => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub path: InboxPath,
    pub offset: Offset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attach {
    Current,
    Resumes(Offset),
    First,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ledger {
    Unattached,
    Attached {
        current: Reading,
        earlier: Vec<Reading>,
    },
}

impl Ledger {
    #[must_use]
    pub fn of(tree: &Tree) -> Self {
        tree.inbox_ledger().clone()
    }

    pub(crate) fn apply_entry(&mut self, entry: &Entry) {
        if let Some(placed) = placing(entry) {
            let current = std::mem::replace(self, Self::Unattached);
            *self = current.after(placed);
        }
    }

    fn after(self, placing: Placing<'_>) -> Self {
        match (self, placing) {
            (Self::Unattached, Placing::Read(_)) => Self::Unattached,
            (Self::Attached { current, earlier }, Placing::Read(offset)) => Self::Attached {
                current: Reading {
                    path: current.path,
                    offset,
                },
                earlier,
            },
            (Self::Unattached, Placing::Attached { path, offset }) => Self::Attached {
                current: Reading {
                    path: path.clone(),
                    offset,
                },
                earlier: Vec::new(),
            },
            (
                Self::Attached {
                    current,
                    mut earlier,
                },
                Placing::Attached { path, offset },
            ) => {
                earlier.retain(|reading| reading.path != *path);
                if current.path != *path {
                    earlier.push(current);
                }
                Self::Attached {
                    current: Reading {
                        path: path.clone(),
                        offset,
                    },
                    earlier,
                }
            }
        }
    }

    #[must_use]
    pub fn standing(&self) -> Standing {
        match self {
            Self::Unattached => Standing::Unattached,
            Self::Attached { current, .. } => Standing::Attached {
                path: current.path.clone(),
                offset: current.offset,
            },
        }
    }

    #[must_use]
    pub fn attach(&self, path: &InboxPath) -> Attach {
        match self {
            Self::Unattached => Attach::First,
            Self::Attached { current, .. } if current.path == *path => Attach::Current,
            Self::Attached { earlier, .. } => earlier
                .iter()
                .find(|reading| reading.path == *path)
                .map_or(Attach::First, |reading| Attach::Resumes(reading.offset)),
        }
    }
}

#[must_use]
pub fn standing(tree: &Tree) -> Standing {
    Ledger::of(tree).standing()
}

pub(crate) fn offset_of(entry: &Entry) -> Option<Offset> {
    placing(entry).map(|placing| placing.offset())
}

#[must_use]
pub fn position(tree: &Tree) -> Option<Offset> {
    tree.last_inbox_offset()
}
