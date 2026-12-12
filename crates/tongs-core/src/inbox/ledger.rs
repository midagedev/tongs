//! How far a session has read its inbox, as its journal says: the one place that turns the records into a position.
//!
//! Three records place a position: an `attached` record (the file, and where reading begins in it), a `message` note and
//! a `refused` record (each, the position just past its line). They are read in journal order whatever branch they are
//! on, since a line read is read, and the last of them is where the session stands.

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

/// The position `entry` places, if it is one of the three records that do.
fn places(entry: &Entry) -> Option<Offset> {
    match &entry.body {
        EntryBody::Inbox(record) => match &record.event {
            InboxEvent::Attached { offset, .. } | InboxEvent::Refused { offset, .. } => {
                Some(*offset)
            }
        },
        EntryBody::Note(note) => note.mail.as_ref().map(|mail| mail.offset),
        EntryBody::Header(_)
        | EntryBody::User(_)
        | EntryBody::Assistant(_)
        | EntryBody::Tool(_)
        | EntryBody::Command(_)
        | EntryBody::Cut(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Policy(_)
        | EntryBody::Engine(_) => None,
    }
}

/// The standing the journal records: the file of the last `attached` record and the position of the last record that
/// places one. A record that reads a line before any attachment places nothing and is left out.
#[must_use]
pub fn standing(tree: &Tree) -> Standing {
    let mut read = None;
    for entry in tree.entries().iter().rev() {
        if let EntryBody::Inbox(record) = &entry.body
            && let InboxEvent::Attached { path, offset } = &record.event
        {
            return Standing::Attached {
                path: path.clone(),
                offset: read.unwrap_or(*offset),
            };
        }
        if read.is_none() {
            read = places(entry);
        }
    }
    Standing::Unattached
}

/// The position the journal's last record places, without going back to the last attachment: what a turn boundary reads,
/// so it costs the distance to the last line read and no more. `None` when no record places one.
#[must_use]
pub fn position(tree: &Tree) -> Option<Offset> {
    tree.entries().iter().rev().find_map(|entry| places(entry))
}
