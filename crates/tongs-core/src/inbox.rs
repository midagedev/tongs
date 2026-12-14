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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub end: Offset,
    pub bytes: u64,
    pub what: Result<Letter, Fault>,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum InboxError {
    #[error(
        "inbox_cut: the inbox {path} holds {len} bytes, fewer than the {offset} this session has read — it was replaced or cut; point --inbox at a file that only grows"
    )]
    Cut {
        path: String,
        len: u64,
        offset: Offset,
    },
    #[error(
        "inbox_not_attached: the journal of this session records no attachment of the inbox {path} — attach the inbox again before the run"
    )]
    NotAttached { path: String },
    #[error(
        "inbox_unreadable: the inbox {path} cannot be read: {detail} — check that it is a file this user can read"
    )]
    Unreadable { path: String, detail: String },
}

pub trait Inbox: Send + Sync {
    fn path(&self) -> &InboxPath;

    fn fetch(&self, from: Offset) -> BoxFuture<'_, Result<Vec<Item>, InboxError>>;

    fn end(&self) -> BoxFuture<'_, Result<Offset, InboxError>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    Beginning,
    End,
}
