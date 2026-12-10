//! Text a command prints that a person reads or types: a path from a journal or the disk is any text, so what is
//! printed of it is made one line and inert here, and what is printed in a command is quoted for the shell that reads
//! it. These are the only two ways a refusal or a list writes such text.

use std::borrow::Cow;
use std::fmt::Write as _;

/// `text` with every control character written out (`\n`, `\u{1b}`), so that it is one line and a terminal acts on none
/// of it. Text with no control character is returned as it is.
pub(crate) fn inert(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// The shell a printed command is typed into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shell {
    /// `sh`, `bash`, `zsh` and the like: single quotes, and `$'…'` for text with a control character.
    Posix,
    /// `cmd` and `PowerShell`: double quotes.
    Windows,
}

impl Shell {
    /// The shell of the machine this build runs on.
    pub(crate) const HOST: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Posix
    };
}

/// `text` as one argument of a command printed for `shell`: as it is when no shell would split or expand it, else
/// quoted. The result is always one line with no control character in it. For a POSIX shell it reads back as exactly
/// `text`, a control character included (`$'…'`, which `bash`, `zsh` and `ksh` read). A Windows path holds no control
/// character and no double quote, so for that shell they are written out and not read back.
pub(crate) fn argument(text: &str, shell: Shell) -> Cow<'_, str> {
    let plain = |c: char| match shell {
        Shell::Posix => c.is_ascii_alphanumeric() || "_.,:/@%+=-".contains(c),
        Shell::Windows => c.is_ascii_alphanumeric() || "_.,:\\/@+=-".contains(c),
    };
    if !text.is_empty() && text.chars().all(plain) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(match shell {
        Shell::Posix => posix_quoted(text),
        Shell::Windows => format!("\"{}\"", inert(text).replace('"', "\\\"")),
    })
}

/// `text` as a POSIX shell word: in single quotes, a single quote closing, escaped and reopening them; with a control
/// character in it, in `$'…'` with each written as an escape the shell reads.
fn posix_quoted(text: &str) -> String {
    if !text.chars().any(char::is_control) {
        return format!("'{}'", text.replace('\'', "'\\''"));
    }
    let mut out = String::from("$'");
    for c in text.chars() {
        match c {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            // Two hex digits for a code under 0x80 (one byte); a longer code is the character, not a byte.
            c if c.is_control() && u32::from(c) < 0x80 => {
                // Writing to a `String` cannot fail.
                write!(out, "\\x{:02x}", u32::from(c)).ok();
            }
            c if c.is_control() => {
                // Writing to a `String` cannot fail.
                write!(out, "\\u{:04x}", u32::from(c)).ok();
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests;
