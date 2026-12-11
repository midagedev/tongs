//! The words of a notes file: which file, which day, one line, and the text of a note that a tool takes (design §7.7).

use std::fmt;

use serde::{Deserialize, Serialize};

use super::error::MemoryError;

/// The most bytes of one note's text.
// PIN(2026-12-12): design value (spec tongs152 M3). A fact worth a line is a sentence or two; 400 bytes is about 100 tokens
// at 4 bytes a token [d], so the model is pushed to write what a later session needs and not what happened.
pub const LINE_MAX: usize = 400;

/// The most bytes of one notes file.
// PIN(2026-12-12): design value (spec tongs152 M3). 8 KiB is about 2,000 tokens at 4 bytes a token [d]: the two files'
// notes cost at most about 4,000 tokens in the first request of a session that starts with them, and a person can read
// either in one screen or two.
pub const FILE_MAX: usize = 8 * 1024;

/// Which notes file: the one of this work folder, or the one every folder shares. The words are the ones the `remember`
/// and `forget` tools take (`scope`) and the events carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// The notes of this work folder (the default).
    #[default]
    Folder,
    /// The notes of every folder.
    User,
}

impl Scope {
    /// Both files, in the order the context note lists them: the person's, then the folder's.
    pub const ALL: [Self; 2] = [Self::User, Self::Folder];

    /// The word a tool call and an event write.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::User => "user",
        }
    }

    /// The scope `word` names, when it names one: exactly [`Scope::word`].
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scope| scope.word() == word)
    }
}

impl fmt::Display for Scope {
    /// `for this folder` or `for every folder`: how a refusal and a card name the file.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Folder => "for this folder",
            Self::User => "for every folder",
        })
    }
}

/// A civil date in UTC as a note's line carries it: `YYYY-MM-DD`, built from numbers that a calendar could have (R8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Day(String);

impl Day {
    /// The day `year`-`month`-`day`; `None` for a year past four digits, a month outside 1 to 12 or a day outside 1 to 31.
    #[must_use]
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        let fits = year <= 9999 && (1..=12).contains(&month) && (1..=31).contains(&day);
        fits.then(|| Self(format!("{year:04}-{month:02}-{day:02}")))
    }

    /// The day as the line writes it.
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

/// The text of a note a tool takes: one line, not empty, with no control character, at most [`LINE_MAX`] bytes. Nothing is
/// trimmed or cut: a text that breaks the rule is refused by name, so what is saved is what the model sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteText(String);

impl NoteText {
    /// Checks `text`.
    ///
    /// # Errors
    ///
    /// [`MemoryError::Empty`] for no character but white space, [`MemoryError::LineBreak`] for a `\n` or a `\r`,
    /// [`MemoryError::ControlCharacter`] for any other control character but a tab, [`MemoryError::TooLong`] for more than
    /// [`LINE_MAX`] bytes (checked last, so a long text with a line break is refused for the line break).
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

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One line of a notes file, as the file holds it. A line a tool saved is `- YYYY-MM-DD text`; a line a person wrote is
/// whatever they wrote, and its text is what follows a leading `- ` or, with none, the whole line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line(String);

/// What a dated line starts with, as bytes: `- `, four digits, `-`, two digits, `-`, two digits and a space.
const DATED: usize = 13;

impl Line {
    /// The line a save writes: `text` under `day`.
    #[must_use]
    pub fn saved(day: &Day, text: &NoteText) -> Self {
        Self(format!("- {day} {}", text.as_str()))
    }

    /// A line as a file holds it, without its line end.
    #[must_use]
    pub fn of_file(raw: &str) -> Self {
        Self(raw.to_owned())
    }

    /// The line as the file holds it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The text a `forget` matches: after `- YYYY-MM-DD ` when the line has it, else after `- `, else the whole line.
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
