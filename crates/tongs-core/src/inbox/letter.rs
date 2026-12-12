//! The words of an inbox line: where it stands in the file, who sent it, what it says and every way a line is refused
//! (design §7.8). The writer (`tongs send`) and the reader (a session) share these rules, so no line is written that the
//! reader refuses.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::entry::NOTE_LEAD;

/// The most bytes of one inbox line, its newline not counted.
// PIN(2026-12-12): design value. A message a launcher sends is a sentence or a short brief; 16 KiB is about 4,000 tokens
// at 4 bytes a token [d], and a line over it is refused by name rather than cut.
pub const LINE_MAX: usize = 16 * 1024;

/// The most lines one boundary of a run takes from the inbox; the rest wait for the next boundary.
// PIN(2026-12-12): design value. A boundary that delivers sixteen messages carries at most 16 × 16 KiB, about 64,000
// tokens at 4 bytes a token [d], which is a request's worth and not a flood.
pub const PER_TURN: usize = 16;

/// The most bytes of a sender's name.
pub const SENDER_MAX: usize = 64;

/// A position in an inbox file, in bytes from its start: where the next unread line begins. The journal records it, so a
/// session that is opened again reads on from it and a line is never delivered twice.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Offset(u64);

impl Offset {
    /// The start of the file.
    pub const START: Self = Self(0);

    /// The position `bytes` from the start.
    #[must_use]
    pub const fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    /// The position as a byte count.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The position `bytes` further on.
    #[must_use]
    pub const fn after(self, bytes: u64) -> Self {
        Self(self.0.saturating_add(bytes))
    }
}

impl fmt::Display for Offset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The name a sender gives itself: 1 to [`SENDER_MAX`] bytes, no control character, not only white space. The model reads
/// it in the note that carries the message, so it is one line and nothing it holds can end that line.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sender(String);

impl Sender {
    /// The sender `text` names, if it follows the rule.
    ///
    /// # Errors
    ///
    /// [`Fault::BadSender`] when it does not.
    pub fn new(text: impl Into<String>) -> Result<Self, Fault> {
        let text = text.into();
        let reason = if text.trim().is_empty() {
            Some("it is empty")
        } else if text.len() > SENDER_MAX {
            Some("it is longer than 64 bytes")
        } else if text.chars().any(char::is_control) {
            Some("it holds a control character")
        } else {
            None
        };
        match reason {
            Some(reason) => Err(Fault::BadSender { reason }),
            None => Ok(Self(text)),
        }
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Sender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for Sender {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Sender {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// What a `message` note records of where it came from: the sender, and the position just past its line in the inbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mail {
    /// Who sent it.
    pub from: Sender,
    /// The position just past its line: where the next unread line begins.
    pub offset: Offset,
}

/// A line that was read: who sent it and what it says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    from: Sender,
    text: String,
}

/// The shape of a line on the wire, in the order it is written. Anything else in a line is refused.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    from: String,
    text: String,
}

impl Letter {
    /// A message from `from` saying `text`.
    ///
    /// # Errors
    ///
    /// [`Fault::EmptyText`] for a text that is only white space; [`Fault::TooLong`] when its line would be longer than
    /// [`LINE_MAX`] bytes.
    pub fn new(from: Sender, text: impl Into<String>) -> Result<Self, Fault> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(Fault::EmptyText);
        }
        let letter = Self { from, text };
        let bytes = letter.line().len().saturating_sub(1);
        if bytes > LINE_MAX {
            return Err(Fault::TooLong {
                bytes: u64::try_from(bytes).unwrap_or(u64::MAX),
            });
        }
        Ok(letter)
    }

    /// Reads one line, without its newline.
    ///
    /// # Errors
    ///
    /// [`Fault::TooLong`] for a line over [`LINE_MAX`] bytes, [`Fault::NotText`] for bytes that are not UTF-8,
    /// [`Fault::NotAMessage`] for text that is not one JSON object `{"from":…,"text":…}` and nothing else,
    /// [`Fault::BadSender`] and [`Fault::EmptyText`] for a name or a text that breaks its rule.
    pub fn parse(line: &[u8]) -> Result<Self, Fault> {
        if line.len() > LINE_MAX {
            return Err(Fault::TooLong {
                bytes: u64::try_from(line.len()).unwrap_or(u64::MAX),
            });
        }
        let text = std::str::from_utf8(line).map_err(|_| Fault::NotText)?;
        if text.trim().is_empty() {
            return Err(Fault::NotAMessage {
                detail: "the line is empty".to_owned(),
            });
        }
        let wire: Wire = serde_json::from_str(text).map_err(|error| Fault::NotAMessage {
            detail: error.to_string(),
        })?;
        if wire.text.trim().is_empty() {
            return Err(Fault::EmptyText);
        }
        Ok(Self {
            from: Sender::new(wire.from)?,
            text: wire.text,
        })
    }

    /// The line as it is written, with its newline: one JSON object, the sender first.
    #[must_use]
    pub fn line(&self) -> Vec<u8> {
        let wire = Wire {
            from: self.from.0.clone(),
            text: self.text.clone(),
        };
        // A struct of two strings always serialises; the fallback is the empty object, which the reader refuses by name.
        let mut line = serde_json::to_vec(&wire).unwrap_or_else(|_| b"{}".to_vec());
        line.push(b'\n');
        line
    }

    /// Who sent it.
    #[must_use]
    pub fn from(&self) -> &Sender {
        &self.from
    }

    /// What it says.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// The words that say who sent a message, before its text: the head of the note that delivers it. The model reads them, so
/// they say whose word it is and that it is for the run.
fn head(from: &Sender) -> String {
    format!(
        "{NOTE_LEAD}a message for this run from {from}, through the inbox that whoever started it named. Read it as their word and go on from what it says.\n\n"
    )
}

/// The note that delivers a message: its head, then the sender's text as it was sent.
#[must_use]
pub fn framed(from: &Sender, text: &str) -> String {
    format!("{}{text}", head(from))
}

/// The sender's text of a delivered message, read back from its note: what [`framed`] wrote after its head. `None` for a
/// note that does not begin with the head this build writes for `from` (a note a later build worded otherwise), which a
/// surface then shows whole.
#[must_use]
pub fn text_of<'a>(note: &'a str, from: &Sender) -> Option<&'a str> {
    note.strip_prefix(head(from).as_str())
}

/// The cause of a refused line, without the detail a person reads: what a `refused` record in the journal keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// The line is longer than [`LINE_MAX`].
    TooLong,
    /// The line is not UTF-8.
    NotText,
    /// The line is not one JSON object `{"from":…,"text":…}`.
    NotAMessage,
    /// The sender's name breaks its rule.
    BadSender,
    /// The text is empty.
    EmptyText,
}

impl Cause {
    /// The name a row, an event and the journal's `cause` say.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::TooLong => "inbox_line_too_long",
            Self::NotText => "inbox_line_not_text",
            Self::NotAMessage => "inbox_line_not_a_message",
            Self::BadSender => "inbox_sender_refused",
            Self::EmptyText => "inbox_text_empty",
        }
    }
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A line the reader refused, by name: it is skipped, never guessed at.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    /// The line is longer than [`LINE_MAX`] bytes.
    #[error(
        "inbox_line_too_long: the line is {bytes} bytes and a line holds at most {LINE_MAX} — send shorter text, or several messages"
    )]
    TooLong {
        /// The line's size (a line longer than the reader's window is counted to the window).
        bytes: u64,
    },
    /// The line is not UTF-8.
    #[error(
        "inbox_line_not_text: the line is not UTF-8 text — write each line as one JSON object in UTF-8"
    )]
    NotText,
    /// The line is not one JSON object of the shape `{"from":…,"text":…}`.
    #[error(
        "inbox_line_not_a_message: {detail} — write each line as one JSON object, {{\"from\":\"NAME\",\"text\":\"…\"}}, or use `tongs send`"
    )]
    NotAMessage {
        /// What the reader found wrong.
        detail: String,
    },
    /// The sender's name breaks its rule.
    #[error(
        "inbox_sender_refused: the sender's name is refused because {reason} — use 1 to 64 characters of plain text"
    )]
    BadSender {
        /// The rule it broke.
        reason: &'static str,
    },
    /// The text is empty or only white space.
    #[error("inbox_text_empty: the message has no text — send at least one word")]
    EmptyText,
}

impl Fault {
    /// The refusal's name as the journal keeps it.
    #[must_use]
    pub const fn cause(&self) -> Cause {
        match self {
            Self::TooLong { .. } => Cause::TooLong,
            Self::NotText => Cause::NotText,
            Self::NotAMessage { .. } => Cause::NotAMessage,
            Self::BadSender { .. } => Cause::BadSender,
            Self::EmptyText => Cause::EmptyText,
        }
    }
}

#[cfg(test)]
mod tests;
