//! The inbox: how a program or an agent that started a session sends it a message while it works (design §7.8).
//!
//! An inbox is a plain append-only text file the launcher owns, one message a line, each `{"from":"NAME","text":"…"}`
//! ([`Letter`]). A session reads the lines past the offset its journal records at each turn boundary, before a request
//! is built and never inside a model answer or a tool, and delivers each as a `message` note ([`crate::entry::NoteKind`])
//! that carries its sender and the position just past its line ([`Mail`]). The journal is the truth about how far the file
//! was read, so a reopened session neither loses a line nor reads one twice ([`standing`]).
//!
//! The file work is a seat ([`Inbox`]) so the run loop reads no file itself (R19): [`FileInbox`] is the one a host uses,
//! and [`send`] is the one writer. A line that is not a message is a refusal with a name ([`Fault`]), journaled and
//! skipped, never guessed at; the offset moves past it.

mod file;
mod ledger;
mod letter;

use thiserror::Error;

use crate::BoxFuture;
use crate::entry::InboxPath;

pub use file::{FileInbox, SendError, WINDOW, send};
pub(crate) use ledger::offset_of;
pub use ledger::{Attach, Ledger, Reading, Standing, position, standing};
pub use letter::{
    Cause, Fault, LINE_MAX, Letter, Mail, Offset, PER_TURN, SENDER_MAX, Sender, framed, text_of,
};

/// One line of an inbox, read: where it ends, how long it was and what it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// The position just past the line's newline: where the next unread line begins.
    pub end: Offset,
    /// The line's size with its newline.
    pub bytes: u64,
    /// The message, or the refusal that skips the line.
    pub what: Result<Letter, Fault>,
}

/// Why an inbox could not be read.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum InboxError {
    /// The file holds fewer bytes than the session has read: it was replaced or cut, so the offset means nothing in it.
    #[error(
        "inbox_cut: the inbox {path} holds {len} bytes, fewer than the {offset} this session has read — it was replaced or cut; point --inbox at a file that only grows"
    )]
    Cut {
        /// The inbox, as the host named it.
        path: String,
        /// The file's size now.
        len: u64,
        /// Where the session had read to.
        offset: Offset,
    },
    /// The session is wired to an inbox its journal has no record of: nothing says where to read from.
    #[error(
        "inbox_not_attached: the journal of this session records no attachment of the inbox {path} — attach the inbox again before the run"
    )]
    NotAttached {
        /// The inbox, as the host named it.
        path: String,
    },
    /// The file cannot be read.
    #[error(
        "inbox_unreadable: the inbox {path} cannot be read: {detail} — check that it is a file this user can read"
    )]
    Unreadable {
        /// The inbox, as the host named it.
        path: String,
        /// What the system said.
        detail: String,
    },
}

/// A session's inbox, as a seat the host hands in: the file work is its, so the run loop does none (R19).
pub trait Inbox: Send + Sync {
    /// The inbox as the host names it; the journal records it, and a session attached to another is not attached to this.
    fn path(&self) -> &InboxPath;

    /// The lines from `from` on that are whole (end with a newline), at most [`PER_TURN`] of them: each a message or a
    /// refusal. A last line with no newline yet is not taken, so a writer in the middle of its write is waited for. A
    /// missing file is an inbox with nothing in it.
    ///
    /// # Errors
    ///
    /// [`InboxError::Cut`] when the file holds fewer than `from` bytes; [`InboxError::Unreadable`] when it cannot be read.
    ///
    /// # Cancel safety
    ///
    /// The read changes nothing, so a dropped future leaves nothing behind; the offset is the journal's, written by the
    /// run when it delivers.
    fn fetch(&self, from: Offset) -> BoxFuture<'_, Result<Vec<Item>, InboxError>>;

    /// Where the file ends now (nothing yet for a missing file): the offset of a session that wants only what arrives
    /// from now on.
    ///
    /// # Errors
    ///
    /// [`InboxError::Unreadable`] when the file cannot be read.
    ///
    /// # Cancel safety
    ///
    /// Reads and changes nothing.
    fn end(&self) -> BoxFuture<'_, Result<Offset, InboxError>>;
}

/// Where an inbox is attached to a session that has not read it yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// At the start of the file: every line in it is for this session. A launcher that began the session writes the file for
    /// it, so this is what a run, a reopened session and the chat's first session take.
    Beginning,
    /// At the file's end now: only what arrives from now on is for this session. A new session made in a chat that already
    /// reads the file takes this, so it does not read what an earlier session was sent.
    End,
}
