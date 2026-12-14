use std::fmt;

use serde::{Deserialize, Serialize};

use super::error::MemoryError;

// PIN(2026-12-12): design value. A fact worth a line is a sentence or two; 400 bytes is about 100 tokens
// at 4 bytes a token [d], so the model is pushed to write what a later session needs and not what happened.
pub const LINE_MAX: usize = 400;

// PIN(2026-12-12): design value. 8 KiB is about 2,000 tokens at 4 bytes a token [d]: the two files'
// notes cost at most about 4,000 tokens in the first request of a session that starts with them, and a person can read
// either in one screen or two.
pub const FILE_MAX: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Folder,
    User,
}

impl Scope {
    pub const ALL: [Self; 2] = [Self::User, Self::Folder];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::User => "user",
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scope| scope.word() == word)
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Folder => "for this folder",
            Self::User => "for every folder",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Day(String);

impl Day {
    #[must_use]
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        let fits = year <= 9999 && (1..=12).contains(&month) && (1..=31).contains(&day);
        fits.then(|| Self(format!("{year:04}-{month:02}-{day:02}")))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteText(String);

impl NoteText {
    pub fn new(text: &str) -> Result<Self, MemoryError> {
        if text.trim().is_empty() {
            return Err(MemoryError::Empty);
        }
        if text.contains(['\n', '\r']) {
            return Err(MemoryError::LineBreak);
        }
        if text.chars().any(|c| c.is_control() && c != '\t') {
            return Err(MemoryError::ControlCharacter);
        }
        if text.len() > LINE_MAX {
            return Err(MemoryError::TooLong { bytes: text.len() });
        }
        Ok(Self(text.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line(String);

const DATED: usize = 13;

impl Line {
    #[must_use]
    pub fn saved(day: &Day, text: &NoteText) -> Self {
        Self(format!("- {day} {}", text.as_str()))
    }

    #[must_use]
    pub fn of_file(raw: &str) -> Self {
        Self(raw.to_owned())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn text(&self) -> &str {
        let raw = self.0.as_str();
        let dated = matches!(
            raw.as_bytes(),
            [b'-', b' ', y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2, b' ', ..]
                if [y1, y2, y3, y4, m1, m2, d1, d2].iter().all(|digit| digit.is_ascii_digit())
        );
        if dated {
            return raw.get(DATED..).unwrap_or(raw);
        }
        raw.strip_prefix("- ").unwrap_or(raw)
    }
}
