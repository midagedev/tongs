//! The reply language: the one setting (`--language NAME`, the config file's `language`) that says which language the
//! model answers in, whatever language the files, the tool results and tongs's own notes are written in.
//!
//! The value is free text a person writes (`Korean`, `한국어`, `Brazilian Portuguese`), and it is a word in a sentence the
//! model reads, so it is checked where it comes in: trimmed, one line, 1 to [`MAX_CHARS`] characters, no control
//! character. A value that fails is refused by name ([`Refusal`]) before any request, never cut and never replaced by the
//! default. Nothing here reads the environment: a language is never guessed from `LANG` or the locale, because a wrong
//! guess is worse than none.
//!
//! What the sentence is, and where it goes in the system text, is `crate::system`'s.

use std::fmt;

/// The most characters a language is written with.
// PIN(2026-12-13): design value. A language is a name or a short phrase ("Brazilian Portuguese", "Korean, informal");
// 40 characters holds the longest names with room for a qualifier, and a value that long is still one clause in a
// sentence. The system text's ceiling counts the sentence with a value of this length (`system::tests`).
pub(crate) const MAX_CHARS: usize = 40;

/// A reply language, as written, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Language(String);

/// Why a value is not a language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Nothing is left once the white space around it is cut.
    Empty,
    /// More than [`MAX_CHARS`] characters.
    TooLong,
    /// A control character (a line break, a tab, an escape) or a Unicode line or paragraph separator inside it.
    Control,
}

impl Refusal {
    /// The refusal as the config file's `language` says it, after the key's name and never quoting the value.
    pub(crate) const fn why(self) -> &'static str {
        match self {
            Self::Empty => "is empty",
            Self::TooLong => "is longer than 40 characters",
            Self::Control => "holds a control character",
        }
    }

    /// What a flag takes, for the refusal that names the flag and the value given.
    pub(crate) const fn expected(self) -> &'static str {
        match self {
            Self::Empty => "a language of 1 to 40 characters (an empty one names none)",
            Self::TooLong => "a language of at most 40 characters (this one is longer)",
            Self::Control => {
                "a language on one line with no control character (this one holds a line break or another)"
            }
        }
    }
}

impl Language {
    /// The language `text` writes: the text with the white space around it cut.
    ///
    /// # Errors
    ///
    /// [`Refusal`] for what is empty, longer than [`MAX_CHARS`] characters, or holds a control character; a control
    /// character is named before the length, so a value with a line break in it is never called merely long.
    pub(crate) fn parse(text: &str) -> Result<Self, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::Empty);
        }
        if text
            .chars()
            .any(|char| char.is_control() || matches!(char, '\u{2028}' | '\u{2029}'))
        {
            return Err(Refusal::Control);
        }
        if text.chars().count() > MAX_CHARS {
            return Err(Refusal::TooLong);
        }
        Ok(Self(text.to_owned()))
    }

    /// The sentence that tells the model to answer in this language: it takes the place of the built-in text's
    /// [`crate::system::DEFAULT_SENTENCE`], and a person's own system file gets it as its last line.
    pub(crate) fn sentence(&self) -> String {
        format!(
            "Answer the user in {}, whatever language the files, tool results and notes are in. Keep code, commands, file contents, identifiers and quoted output as they are.",
            self.0
        )
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests;
