//! The inbox as a file: the reader a session's host hands it ([`FileInbox`]) and the one writer ([`send`]).
//!
//! A writer appends one whole line with one write call to a file opened for appending, so two writers never mix their
//! bytes and a reader that reaches the line sees all of it or none of it, and a line it sees without its newline is one
//! still being written, which it waits for.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};

use memchr::memchr;

use super::{Fault, Inbox, InboxError, Item, LINE_MAX, Letter, Offset, PER_TURN};
use crate::BoxFuture;
use crate::entry::InboxPath;

/// The most bytes one fetch reads: [`PER_TURN`] lines of the longest size and their newlines. A line that fills it with no
/// newline is over [`LINE_MAX`] whatever follows, so it is refused by name and the window is skipped (a line longer than
/// the window is refused window by window, each by name).
pub const WINDOW: usize = PER_TURN * (LINE_MAX + 1);

/// An inbox that is a file at an absolute path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInbox {
    path: InboxPath,
}

impl FileInbox {
    /// The inbox at `path`.
    #[must_use]
    pub const fn new(path: InboxPath) -> Self {
        Self { path }
    }
}

impl Inbox for FileInbox {
    fn path(&self) -> &InboxPath {
        &self.path
    }

    fn fetch(&self, from: Offset) -> BoxFuture<'_, Result<Vec<Item>, InboxError>> {
        let path = self.path.clone();
        Box::pin(async move {
            let shown = path.as_str().to_owned();
            tokio::task::spawn_blocking(move || read_from(&path, from))
                .await
                .unwrap_or_else(|lost| {
                    Err(InboxError::Unreadable {
                        path: shown,
                        detail: lost.to_string(),
                    })
                })
        })
    }

    fn end(&self) -> BoxFuture<'_, Result<Offset, InboxError>> {
        let path = self.path.clone();
        Box::pin(async move {
            let shown = path.as_str().to_owned();
            tokio::task::spawn_blocking(move || length_of(&path))
                .await
                .unwrap_or_else(|lost| {
                    Err(InboxError::Unreadable {
                        path: shown,
                        detail: lost.to_string(),
                    })
                })
        })
    }
}

/// The error for a failed system call on `path`.
fn unreadable(path: &InboxPath, error: &io::Error) -> InboxError {
    InboxError::Unreadable {
        path: path.as_str().to_owned(),
        detail: error.to_string(),
    }
}

/// A byte count as the offset's unit: counts here are far below `u64::MAX`, and the cap is only for the type.
fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// The file's size; a file that is not there is empty.
fn length_of(path: &InboxPath) -> Result<Offset, InboxError> {
    match std::fs::metadata(path.as_str()) {
        Ok(meta) => Ok(Offset::new(meta.len())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Offset::START),
        Err(error) => Err(unreadable(path, &error)),
    }
}

/// The whole lines of the file from `from`, at most [`PER_TURN`] of them, read from one window of the file.
fn read_from(path: &InboxPath, from: Offset) -> Result<Vec<Item>, InboxError> {
    let cut = |len: u64| InboxError::Cut {
        path: path.as_str().to_owned(),
        len,
        offset: from,
    };
    let mut file = match File::open(path.as_str()) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A file never written is an inbox with nothing in it; one that was there and is gone was cut.
            return if from == Offset::START {
                Ok(Vec::new())
            } else {
                Err(cut(0))
            };
        }
        Err(error) => return Err(unreadable(path, &error)),
    };
    let len = file
        .metadata()
        .map_err(|error| unreadable(path, &error))?
        .len();
    if len < from.get() {
        return Err(cut(len));
    }
    let unread = len - from.get();
    if unread == 0 {
        return Ok(Vec::new());
    }
    let take = usize::try_from(unread).map_or(WINDOW, |unread| unread.min(WINDOW));
    file.seek(SeekFrom::Start(from.get()))
        .map_err(|error| unreadable(path, &error))?;
    let mut window = vec![0u8; take];
    file.read_exact(&mut window)
        .map_err(|error| unreadable(path, &error))?;
    Ok(lines_of(&window, from))
}

/// The whole lines in `window`, which begins at `from`: each read as a message or refused by name, at most [`PER_TURN`].
fn lines_of(window: &[u8], from: Offset) -> Vec<Item> {
    let mut items = Vec::new();
    let mut start = 0;
    while items.len() < PER_TURN {
        let rest = window.get(start..).unwrap_or_default();
        let Some(newline) = memchr(b'\n', rest) else {
            // A window that holds no line end at all is one line over the bound: it is refused and skipped. Any other
            // tail is a line still being written, and is read again once it ends.
            if start == 0 && rest.len() >= WINDOW {
                items.push(Item {
                    end: from.after(count(rest.len())),
                    bytes: count(rest.len()),
                    what: Err(Fault::TooLong {
                        bytes: count(rest.len()),
                    }),
                });
            }
            break;
        };
        let line = rest.get(..newline).unwrap_or_default();
        start += newline + 1;
        items.push(Item {
            end: from.after(count(start)),
            bytes: count(newline + 1),
            what: Letter::parse(line),
        });
    }
    items
}

/// Why a line could not be appended to an inbox.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    /// The file cannot be opened for appending or written.
    #[error(
        "inbox_unwritable: the inbox {path} cannot be appended to: {detail} — check that its folder exists and that this user may write it"
    )]
    Unwritable {
        /// The inbox, as given.
        path: String,
        /// What the system said.
        detail: String,
    },
    /// The write took fewer bytes than the line holds: the file now ends in part of a line.
    #[error(
        "inbox_short_write: only {wrote} of {of} bytes of the line reached the inbox {path} — the file ends in part of a line, which the next message joins and makes one refused line; remove that tail by hand, or write the message again after it"
    )]
    Short {
        /// The inbox, as given.
        path: String,
        /// How many bytes the write took.
        wrote: usize,
        /// How many the line holds.
        of: usize,
    },
}

/// Appends `letter`'s line to the inbox at `path`: one write call to a file opened for appending (created when it is not
/// there), so two senders never mix their bytes. Nothing is read first.
///
/// # Errors
///
/// [`SendError::Unwritable`] when the file cannot be opened or written; [`SendError::Short`] when the one write took fewer
/// bytes than the line holds.
pub fn send(path: &InboxPath, letter: &Letter) -> Result<(), SendError> {
    let unwritable = |error: &io::Error| SendError::Unwritable {
        path: path.as_str().to_owned(),
        detail: error.to_string(),
    };
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path.as_str())
        .map_err(|error| unwritable(&error))?;
    let line = letter.line();
    let wrote = file.write(&line).map_err(|error| unwritable(&error))?;
    if wrote == line.len() {
        Ok(())
    } else {
        Err(SendError::Short {
            path: path.as_str().to_owned(),
            wrote,
            of: line.len(),
        })
    }
}

#[cfg(test)]
mod tests;
