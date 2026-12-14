use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use thiserror::Error;

use crate::ids::SessionId;
use crate::units::UnixMillis;

// PIN(2026-12-12): design value. A progress line, a question or a final report is a few sentences; 4 KiB is about 1,000
// tokens at 4 bytes a token [d], and a text over it is refused by name rather than cut, so the model can say it shorter.
pub const TEXT_MAX: usize = 4 * 1024;

// PIN(2026-12-12): design value. One line a few turns is progress and 32 is more than a launcher reads; the bound only
// stops a model that calls `tell` in a loop from filling the file, and the run's own turn limit is the real bound of a run.
pub const PER_RUN: u32 = 32;

pub type Stamp = fn(UnixMillis) -> String;

#[derive(Clone, Debug)]
pub struct Outbox {
    path: PathBuf,
    stamp: Stamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Post {
    pub turn: u32,
    pub text: String,
}

#[derive(Serialize)]
struct Line<'a> {
    at: &'a str,
    session: String,
    turn: u32,
    text: &'a str,
}

impl Outbox {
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

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn check(text: &str) -> Result<(), OutboxError> {
        if text.trim().is_empty() {
            return Err(OutboxError::Empty);
        }
        if text.len() > TEXT_MAX {
            return Err(OutboxError::TooLong { bytes: text.len() });
        }
        Ok(())
    }

    #[must_use]
    pub fn line(&self, session: SessionId, turn: u32, at: UnixMillis, text: &str) -> Vec<u8> {
        let stamped = (self.stamp)(at);
        let line = Line {
            at: &stamped,
            session: session.to_string(),
            turn,
            text,
        };
        // WHY: a struct of strings and a number always serialises; the fallback is the empty object, which a reader that
        // reads lines as objects takes as a line with no fields.
        let mut bytes = serde_json::to_vec(&line).unwrap_or_else(|_| b"{}".to_vec());
        bytes.push(b'\n');
        bytes
    }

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

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum OutboxError {
    #[error(
        "outbox_path_not_absolute: the outbox {path} is not an absolute path — name the file by its full path"
    )]
    NotAbsolute { path: String },
    #[error("outbox_text_empty: the text is empty — write what the launcher should know")]
    Empty,
    #[error(
        "outbox_text_too_long: the text is {bytes} bytes and a call holds at most {TEXT_MAX} — say it shorter"
    )]
    TooLong { bytes: usize },
    #[error(
        "outbox_full: this run already wrote {PER_RUN} lines, the most one run writes — put the rest in your final answer"
    )]
    Full,
    #[error(
        "outbox_outside_run: the call was made outside a run, so it has no session and no turn — call it from a run"
    )]
    OutsideRun,
    #[error(
        "outbox_unwritable: the outbox {path} cannot be appended to: {detail} — check that its folder exists and that this user may write it"
    )]
    Unwritable { path: String, detail: String },
}

impl OutboxError {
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
