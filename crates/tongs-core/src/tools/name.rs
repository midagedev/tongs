//! `ToolName`: a tool's name, checked once (R8).

use std::fmt;

use super::error::ToolError;

/// The longest tool name an OpenAI-compatible endpoint takes.
// PIN(2026-12-09): the function-name limit of the chat-completions `tools` field [u].
const MAX_NAME_BYTES: usize = 64;

/// A tool's name: 1 to 64 lowercase letters, digits and underscores, starting with a letter. Models copy a name into a
/// call, and small ones copy it best when it is plain.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ToolName(String);

impl ToolName {
    /// Checks `name`.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadToolName`] for any other text.
    pub fn new(name: &str) -> Result<Self, ToolError> {
        let mut chars = name.chars();
        let starts_right = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        let rest_right = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if starts_right && rest_right && name.len() <= MAX_NAME_BYTES {
            Ok(Self(name.to_owned()))
        } else {
            Err(ToolError::BadToolName {
                name: name.to_owned(),
            })
        }
    }

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ToolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_name_passes_and_anything_else_is_named() {
        assert!(ToolName::new("read").is_ok(), "a plain word is a name");
        assert!(
            ToolName::new("web_search2").is_ok(),
            "digits and underscores are fine"
        );
        for bad in [
            "",
            "Read",
            "readFile",
            "2fast",
            "a-b",
            "a b",
            "naïve",
            &"x".repeat(65),
        ] {
            assert!(
                matches!(ToolName::new(bad), Err(ToolError::BadToolName { .. })),
                "{bad:?} is not a tool name"
            );
        }
    }
}
