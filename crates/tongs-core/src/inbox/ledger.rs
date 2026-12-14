//! How far a session has read each inbox it was attached to, as its journal says: the one place that turns the records
//! into positions.
//!
//! Three records place a position: an `attached` record (the file, and where reading begins in it), a `message` note and
//! a `refused` record (each, the position just past its line). They are read in journal order whatever branch they are
//! on, since a line read is read. A line read moves the file the session was attached to when it was read; an attachment
//! makes its file the current one and leaves every file it was attached to before where it was, so attaching a file the
//! session already read resumes it there ([`Ledger::attach`]) and a line is delivered once however the files alternate.

use super::Offset;
use crate::entry::{Entry, EntryBody, InboxEvent, InboxPath};
use crate::tree::Tree;

/// Where a session stands with its inbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// No inbox was ever attached to the session.
    Unattached,
    /// The inbox the session was last attached to, and the position it has read to in it.
    Attached {
        /// The file.
        path: InboxPath,
        /// Where the next unread line begins.
        offset: Offset,
    },
}

/// What a record that places a position says.
enum Placing<'a> {
    /// The session was attached to `path`, reading begins at `offset`.
    Attached { path: &'a InboxPath, offset: Offset },
    /// A line was read in the file the session was attached to; the next begins at the position.
    Read(Offset),
}

impl Placing<'_> {
    /// The position the record places.
    const fn offset(&self) -> Offset {
        match self {
            Self::Attached { offset, .. } | Self::Read(offset) => *offset,
        }
    }
}

/// What `entry` places, if it is one of the three records that place a position.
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

/// An inbox file and how far the session has read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    /// The file.
    pub path: InboxPath,
    /// Where the next unread line begins.
    pub offset: Offset,
}

/// What attaching a file comes to ([`Ledger::attach`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attach {
    /// It is the file the session reads: the journal already says where it stands, and nothing is recorded.
    Current,
    /// The session read it before and was attached to another file since: reading goes on from here.
    Resumes(Offset),
    /// The journal has no record of the file: where reading begins is for the host to say.
    First,
}

/// What a session's journal says of every inbox it was attached to: the one it reads now, and each it read before with
/// how far. Each variant holds what exists in it: a session never attached has no file, and an attached one has a
/// current file and the others, none of them twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ledger {
    /// No inbox was ever attached to the session.
    Unattached,
    /// The session reads `current`; `earlier` are the files it was attached to before, in the order it left them.
    Attached {
        /// The file the session was last attached to, and how far it has read it.
        current: Reading,
        /// The files it read before, each where it was left.
        earlier: Vec<Reading>,
    },
}

impl Ledger {
    /// The ledger the journal records: its records in order, each applied to the ledger before it. A record that reads a
    /// line before any attachment places nothing and is left out.
    #[must_use]
    pub fn of(tree: &Tree) -> Self {
        tree.inbox_ledger().clone()
    }

    /// Updates this ledger with `entry`, if it is one of the records that place a position.
    pub(crate) fn apply_entry(&mut self, entry: &Entry) {
        if let Some(placed) = placing(entry) {
            let current = std::mem::replace(self, Self::Unattached);
            *self = current.after(placed);
        }
    }

    /// The ledger after one record that places a position.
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

    /// Where the session stands with the file it reads now.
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

    /// What attaching `path` to this session comes to.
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

/// The standing the journal records: the file of the last `attached` record and the position of the last record that
/// places one while it was current ([`Ledger::standing`]).
#[must_use]
pub fn standing(tree: &Tree) -> Standing {
    Ledger::of(tree).standing()
}

/// The offset `entry` places, if it is one of the records that place a position.
pub(crate) fn offset_of(entry: &Entry) -> Option<Offset> {
    placing(entry).map(|placing| placing.offset())
}

/// The position the journal's last record places, without going back to the last attachment: what a turn boundary reads,
/// so it costs the distance to the last line read and no more. `None` when no record places one.
#[must_use]
pub fn position(tree: &Tree) -> Option<Offset> {
    tree.last_inbox_offset()
}
