use std::fmt;

// PIN(2026-12-13): design value. A language is a name or a short phrase ("Brazilian Portuguese", "Korean, informal");
// 40 characters holds the longest names with room for a qualifier, and a value that long is still one clause in a
// sentence. The system text's ceiling counts the sentence with a value of this length (`system::tests`).
pub(crate) const MAX_CHARS: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Language(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Empty,
    TooLong,
    Control,
}

impl Refusal {
    pub(crate) const fn why(self) -> &'static str {
        match self {
            Self::Empty => "is empty",
            Self::TooLong => "is longer than 40 characters",
            Self::Control => "holds a control character",
        }
    }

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
