use std::fmt;

use serde::{Deserialize, Serialize};

use crate::entry::NOTE_LEAD;

// PIN(2026-12-12): design value. A message a launcher sends is a sentence or a short brief; 16 KiB is about 4,000 tokens
// at 4 bytes a token [d], and a line over it is refused by name rather than cut.
pub const LINE_MAX: usize = 16 * 1024;

// PIN(2026-12-12): design value. A boundary that delivers sixteen messages carries at most 16 × 16 KiB, about 64,000
// tokens at 4 bytes a token [d], which is a request's worth and not a flood.
pub const PER_TURN: usize = 16;

pub const SENDER_MAX: usize = 64;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Offset(u64);

impl Offset {
    pub const START: Self = Self(0);

    #[must_use]
    pub const fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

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

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sender(String);

impl Sender {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mail {
    pub from: Sender,
    pub offset: Offset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    from: Sender,
    text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    from: String,
    text: String,
}

impl Letter {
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

    #[must_use]
    pub fn line(&self) -> Vec<u8> {
        let wire = Wire {
            from: self.from.0.clone(),
            text: self.text.clone(),
        };
        // WHY: a struct of two strings always serialises; the fallback is the empty object, which the reader refuses by name.
        let mut line = serde_json::to_vec(&wire).unwrap_or_else(|_| b"{}".to_vec());
        line.push(b'\n');
        line
    }

    #[must_use]
    pub fn from(&self) -> &Sender {
        &self.from
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }
}

fn head(from: &Sender) -> String {
    format!(
        "{NOTE_LEAD}a message for this run from {from}, through the inbox that whoever started it named. Read it as their word and go on from what it says.\n\n"
    )
}

#[must_use]
pub fn framed(from: &Sender, text: &str) -> String {
    format!("{}{text}", head(from))
}

#[must_use]
pub fn text_of<'a>(note: &'a str, from: &Sender) -> Option<&'a str> {
    note.strip_prefix(head(from).as_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    TooLong,
    NotText,
    NotAMessage,
    BadSender,
    EmptyText,
}

impl Cause {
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

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error(
        "inbox_line_too_long: the line is {bytes} bytes and a line holds at most {LINE_MAX} — send shorter text, or several messages"
    )]
    TooLong { bytes: u64 },
    #[error(
        "inbox_line_not_text: the line is not UTF-8 text — write each line as one JSON object in UTF-8"
    )]
    NotText,
    #[error(
        "inbox_line_not_a_message: {detail} — write each line as one JSON object, {{\"from\":\"NAME\",\"text\":\"…\"}}, or use `tongs send`"
    )]
    NotAMessage { detail: String },
    #[error(
        "inbox_sender_refused: the sender's name is refused because {reason} — use 1 to 64 characters of plain text"
    )]
    BadSender { reason: &'static str },
    #[error("inbox_text_empty: the message has no text — send at least one word")]
    EmptyText,
}

impl Fault {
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
