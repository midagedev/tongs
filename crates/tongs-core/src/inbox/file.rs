use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};

use memchr::memchr;

use super::{Fault, Inbox, InboxError, Item, LINE_MAX, Letter, Offset, PER_TURN};
use crate::BoxFuture;
use crate::entry::InboxPath;

pub const WINDOW: usize = PER_TURN * (LINE_MAX + 1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInbox {
    path: InboxPath,
}

impl FileInbox {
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

fn unreadable(path: &InboxPath, error: &io::Error) -> InboxError {
    InboxError::Unreadable {
        path: path.as_str().to_owned(),
        detail: error.to_string(),
    }
}

fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

fn length_of(path: &InboxPath) -> Result<Offset, InboxError> {
    match std::fs::metadata(path.as_str()) {
        Ok(meta) => Ok(Offset::new(meta.len())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Offset::START),
        Err(error) => Err(unreadable(path, &error)),
    }
}

fn read_from(path: &InboxPath, from: Offset) -> Result<Vec<Item>, InboxError> {
    let cut = |len: u64| InboxError::Cut {
        path: path.as_str().to_owned(),
        len,
        offset: from,
    };
    let mut file = match File::open(path.as_str()) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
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

fn lines_of(window: &[u8], from: Offset) -> Vec<Item> {
    let mut items = Vec::new();
    let mut start = 0;
    while items.len() < PER_TURN {
        let rest = window.get(start..).unwrap_or_default();
        let Some(newline) = memchr(b'\n', rest) else {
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

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error(
        "inbox_unwritable: the inbox {path} cannot be appended to: {detail} — check that its folder exists and that this user may write it"
    )]
    Unwritable { path: String, detail: String },
    #[error(
        "inbox_short_write: only {wrote} of {of} bytes of the line reached the inbox {path} — the file ends in part of a line, which the next message joins and makes one refused line; remove that tail by hand, or write the message again after it"
    )]
    Short {
        path: String,
        wrote: usize,
        of: usize,
    },
}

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
