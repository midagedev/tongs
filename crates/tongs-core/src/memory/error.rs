//! `MemoryError`: every way a note is refused or a notes file cannot be used, by name (R3, design §7.7).
//!
//! Each variant has two texts, as a tool's refusal does ([`crate::tools::ToolError`]): `Display` is for a person,
//! `<name>: <what> — <next step>`, and [`MemoryError::for_model`] is one sentence the model can act on.

use std::io;

use thiserror::Error;

use super::{FILE_MAX, LINE_MAX, Scope};

/// How many notes a refusal names so the model can pick one: the oldest ones of a full file, the likeliest ones of a
/// `forget` that found nothing.
// PIN(2026-12-12): design value (spec tongs152 M3: "the three oldest lines"). Three notes of at most 400 bytes are about 300
// tokens at 4 bytes a token [d], which is enough to pick one and little enough that a refusal does not fill the context.
pub(crate) const NAMED: usize = 3;

/// A note refused, or a notes file that cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum MemoryError {
    /// The note's text is empty, or only white space.
    #[error(
        "memory_line_empty: the note's text is empty — write one sentence the next session should know"
    )]
    Empty,
    /// The note's text holds a line break.
    #[error(
        "memory_line_break: the note's text holds a line break — a note is one line; write it as one sentence"
    )]
    LineBreak,
    /// The note's text holds a control character other than a tab.
    #[error(
        "memory_control_character: the note's text holds a control character — write plain text"
    )]
    ControlCharacter,
    /// The note's text is over [`LINE_MAX`] bytes.
    #[error(
        "memory_line_too_long: the note's text is {bytes} bytes and a note holds at most {LINE_MAX} — say it shorter"
    )]
    TooLong {
        /// The text's size.
        bytes: usize,
    },
    /// Saving the note would take the file over [`FILE_MAX`] bytes.
    #[error(
        "memory_full: the notes {scope} hold {bytes} of {FILE_MAX} bytes and this note would pass the bound by {over} — forget a note that is out of date, or save this one shorter"
    )]
    Full {
        /// Which file.
        scope: Scope,
        /// What the file holds now.
        bytes: usize,
        /// How many bytes the file would pass the bound by.
        over: usize,
        /// The text of the oldest notes of the file, oldest first, at most three (`NAMED`).
        oldest: Vec<String>,
    },
    /// No note of the file says exactly that.
    #[error(
        "memory_no_such_note: no note {scope} says exactly that — copy the text of a note exactly, without its leading `- ` and date"
    )]
    NoSuchNote {
        /// Which file.
        scope: Scope,
        /// The text of the notes that hold the asked text, else of the oldest ones, at most three (`NAMED`).
        near: Vec<String>,
        /// How many notes the file holds.
        notes: usize,
    },
    /// More than one note of the file says exactly that.
    #[error(
        "memory_several_notes: {count} notes {scope} say exactly that — the person can remove the copies with `tongs memory --edit`"
    )]
    SeveralNotes {
        /// Which file.
        scope: Scope,
        /// How many.
        count: usize,
    },
    /// The clock's day has no four-digit year, so a line cannot be dated.
    #[error(
        "memory_no_date: the clock reads a year a note's date cannot hold — set the machine's clock right"
    )]
    NoDate,
    /// A notes file is over [`FILE_MAX`] bytes: no session starts with it, as a note cut short would hide what it holds.
    #[error(
        "memory_file_too_large: {file} holds {bytes} bytes and a notes file holds at most {FILE_MAX} — shorten it with `tongs memory --edit`, or start with --no-memory"
    )]
    FileTooLarge {
        /// The file, as shown.
        file: String,
        /// Its size.
        bytes: usize,
    },
    /// A notes file is not UTF-8 text.
    #[error(
        "memory_not_text: {file} is not UTF-8 text — fix it with `tongs memory --edit`, or start with --no-memory"
    )]
    NotText {
        /// The file, as shown.
        file: String,
    },
    /// The file system failed.
    #[error("memory_io_error: {op} {file} failed ({kind}) — check that the folder may be written")]
    Io {
        /// What was being done: `read`, `write`, `lock` and so on.
        op: &'static str,
        /// The file, as shown.
        file: String,
        /// The kind the operating system reported.
        kind: io::ErrorKind,
    },
}

impl MemoryError {
    /// The stable name of the refusal, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Empty => "memory_line_empty",
            Self::LineBreak => "memory_line_break",
            Self::ControlCharacter => "memory_control_character",
            Self::TooLong { .. } => "memory_line_too_long",
            Self::Full { .. } => "memory_full",
            Self::NoDate => "memory_no_date",
            Self::NoSuchNote { .. } => "memory_no_such_note",
            Self::SeveralNotes { .. } => "memory_several_notes",
            Self::FileTooLarge { .. } => "memory_file_too_large",
            Self::NotText { .. } => "memory_not_text",
            Self::Io { .. } => "memory_io_error",
        }
    }

    /// The text the model reads: what happened and what to do next, with no path, pid or time in it.
    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::Empty => format!("{name}: the text is empty; send one sentence."),
            Self::LineBreak => {
                format!(
                    "{name}: the text has a line break; a note is one line, so write it as one sentence."
                )
            }
            Self::ControlCharacter => {
                format!("{name}: the text has a control character; write plain text.")
            }
            Self::TooLong { bytes } => format!(
                "{name}: the text is {bytes} bytes and a note holds at most {LINE_MAX}; say it shorter."
            ),
            Self::Full {
                scope,
                bytes,
                over,
                oldest,
            } => format!(
                "{name}: the notes {scope} hold {bytes} of {FILE_MAX} bytes and this note would pass the bound by {over}; forget a note that is out of date with forget, or save this one shorter. The oldest notes are: {}.",
                quoted(oldest)
            ),
            Self::NoSuchNote { scope, near, notes } => {
                let held = if near.is_empty() {
                    format!("the file holds {notes} notes")
                } else {
                    format!("notes that may be the one you mean: {}", quoted(near))
                };
                format!(
                    "{name}: no note {scope} says exactly that; {held}. Send the text of a note exactly, without its leading `- ` and date."
                )
            }
            Self::SeveralNotes { scope, count } => format!(
                "{name}: {count} notes {scope} say exactly that, so none was removed; tell the user, who can remove the copies."
            ),
            Self::NoDate => {
                format!(
                    "{name}: the clock has no usable date, so the note was not saved; tell the user."
                )
            }
            Self::FileTooLarge { .. } | Self::NotText { .. } => {
                format!("{name}: the notes file cannot be used; tell the user.")
            }
            Self::Io { op, kind, .. } => {
                format!("{name}: {op} failed ({kind}); try again, or tell the user.")
            }
        }
    }
}

/// Texts as a refusal lists them: each in quotes, joined by commas.
fn quoted(texts: &[String]) -> String {
    texts
        .iter()
        .map(|text| format!("{text:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}
