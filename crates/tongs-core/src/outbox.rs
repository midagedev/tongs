//! The outbox: how a session tells whoever started it something while it works (design §7.9).
//!
//! An outbox is a plain append-only text file the launcher owns. The model's `tell` tool appends one line to it, one JSON
//! object, `{"at":"<utc>","session":"<id>","turn":N,"text":"…"}`, with one write call to a file opened for appending, so
//! two sessions that name one file never mix their bytes and a reader sees a line whole or not at all ([`Outbox`]). The
//! text and the count of lines a run writes are bounded ([`TEXT_MAX`], [`PER_RUN`]), and a call over a bound is answered
//! with a refusal by name ([`OutboxError`]), never cut.
//!
//! The file work is blocking, so the tool runs it under `spawn_blocking` (R19); the library reads no clock and no
//! environment (R18): the instant comes from the clock seat with the call, and its text from the host's [`Stamp`].

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use thiserror::Error;

use crate::ids::SessionId;
use crate::units::UnixMillis;

/// The most bytes of one `tell` call's text.
// PIN(2026-12-12): design value. A progress line, a question or a final report is a few sentences; 4 KiB is about 1,000
// tokens at 4 bytes a token [d], and a text over it is refused by name rather than cut, so the model can say it shorter.
pub const TEXT_MAX: usize = 4 * 1024;

/// The most `tell` calls one run answers; the next is refused by name.
// PIN(2026-12-12): design value. One line a few turns is progress and 32 is more than a launcher reads; the bound only
// stops a model that calls `tell` in a loop from filling the file, and the run's own turn limit is the real bound of a run.
pub const PER_RUN: u32 = 32;

/// How a host writes an instant as text: the line's `at`. A function and not a seat that holds state, since it is a
/// calendar rule: the library has no time zone source and reads no clock (R18), so the host names the format.
pub type Stamp = fn(UnixMillis) -> String;

/// The outbox a host attached: the file and how an instant is written to it.
#[derive(Clone, Debug)]
pub struct Outbox {
    path: PathBuf,
    stamp: Stamp,
}

/// What a `tell` call wrote, as the run reads it back to say so ([`crate::events::Event::Posted`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Post {
    /// The turn of the call.
    pub turn: u32,
    /// The text, as written.
    pub text: String,
}

/// The shape of a line, in the order it is written.
#[derive(Serialize)]
struct Line<'a> {
    at: &'a str,
    session: String,
    turn: u32,
    text: &'a str,
}

impl Outbox {
    /// The outbox at `path`, which names the file by an absolute path, so the line lands in the same file whatever the
    /// process's folder is; `stamp` writes the instants.
    ///
    /// # Errors
    ///
    /// [`OutboxError::NotAbsolute`] for a path that is not absolute.
    pub fn new(path: &Path, stamp: Stamp) -> Result<Self, OutboxError> {
        if !path.is_absolute() {
            return Err(OutboxError::NotAbsolute {
                path: path.display().to_string(),
            });
        }
        Ok(Self {
            path: path.to_path_buf(),
            stamp,
        })
    }

    /// The file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The text `text` is checked against: not blank, at most [`TEXT_MAX`] bytes.
    ///
    /// # Errors
    ///
    /// [`OutboxError::Empty`] and [`OutboxError::TooLong`].
    pub fn check(text: &str) -> Result<(), OutboxError> {
        if text.trim().is_empty() {
            return Err(OutboxError::Empty);
        }
        if text.len() > TEXT_MAX {
            return Err(OutboxError::TooLong { bytes: text.len() });
        }
        Ok(())
    }

    /// The line a call at `at` in `session`'s `turn` writes for `text`, with its newline.
    #[must_use]
    pub fn line(&self, session: SessionId, turn: u32, at: UnixMillis, text: &str) -> Vec<u8> {
        let stamped = (self.stamp)(at);
        let line = Line {
            at: &stamped,
            session: session.to_string(),
            turn,
            text,
        };
        // A struct of strings and a number always serialises; the fallback is the empty object, which a reader that
        // reads lines as objects takes as a line with no fields.
        let mut bytes = serde_json::to_vec(&line).unwrap_or_else(|_| b"{}".to_vec());
        bytes.push(b'\n');
        bytes
    }

    /// Appends `line`, which [`Outbox::line`] made: one write call to the file opened for appending, created when it is
    /// not there. Blocking.
    ///
    /// # Errors
    ///
    /// [`OutboxError::Unwritable`] when the file cannot be opened, or the write took fewer bytes than the line holds.
    pub fn append(&self, line: &[u8]) -> Result<(), OutboxError> {
        let unwritable = |detail: String| OutboxError::Unwritable {
            path: self.path.display().to_string(),
            detail,
        };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|error| unwritable(error.to_string()))?;
        let wrote = file
            .write(line)
            .map_err(|error: io::Error| unwritable(error.to_string()))?;
        if wrote == line.len() {
            Ok(())
        } else {
            Err(unwritable(format!(
                "the write took {wrote} of {} bytes",
                line.len()
            )))
        }
    }
}

/// A `tell` call refused, or an outbox that cannot be used, by name (R3, design §7.9).
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum OutboxError {
    /// The outbox's path is not absolute.
    #[error(
        "outbox_path_not_absolute: the outbox {path} is not an absolute path — name the file by its full path"
    )]
    NotAbsolute {
        /// The path as given.
        path: String,
    },
    /// The text is empty, or only white space.
    #[error("outbox_text_empty: the text is empty — write what the launcher should know")]
    Empty,
    /// The text is over [`TEXT_MAX`] bytes.
    #[error(
        "outbox_text_too_long: the text is {bytes} bytes and a call holds at most {TEXT_MAX} — say it shorter"
    )]
    TooLong {
        /// The text's size.
        bytes: usize,
    },
    /// The run already made [`PER_RUN`] calls.
    #[error(
        "outbox_full: this run already wrote {PER_RUN} lines, the most one run writes — put the rest in your final answer"
    )]
    Full,
    /// The call was made where no run stands behind it, so it has no session and no turn to write.
    #[error(
        "outbox_outside_run: the call was made outside a run, so it has no session and no turn — call it from a run"
    )]
    OutsideRun,
    /// The file cannot be opened for appending or written.
    #[error(
        "outbox_unwritable: the outbox {path} cannot be appended to: {detail} — check that its folder exists and that this user may write it"
    )]
    Unwritable {
        /// The outbox, as given.
        path: String,
        /// What the system said.
        detail: String,
    },
}

impl OutboxError {
    /// The stable name of the refusal, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NotAbsolute { .. } => "outbox_path_not_absolute",
            Self::Empty => "outbox_text_empty",
            Self::TooLong { .. } => "outbox_text_too_long",
            Self::Full => "outbox_full",
            Self::OutsideRun => "outbox_outside_run",
            Self::Unwritable { .. } => "outbox_unwritable",
        }
    }

    /// The text the model reads: what happened and what to do next, with no path in it.
    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::NotAbsolute { .. } | Self::OutsideRun | Self::Unwritable { .. } => {
                format!(
                    "{name}: the message could not be written; go on with the task and say it in your final answer."
                )
            }
            Self::Empty => format!("{name}: the text is empty; send one sentence."),
            Self::TooLong { bytes } => format!(
                "{name}: the text is {bytes} bytes and a call holds at most {TEXT_MAX}; say it shorter."
            ),
            Self::Full => format!(
                "{name}: this run already wrote {PER_RUN} lines, the most one run writes; go on, and put the rest in your final answer."
            ),
        }
    }
}

#[cfg(test)]
mod tests;
