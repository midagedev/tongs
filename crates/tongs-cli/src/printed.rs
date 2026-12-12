//! Text a command prints that a person reads or types: a path from a journal or the disk is any text, so what is
//! printed of it is made one line and inert here, and what is printed in a command is quoted for the shell that reads
//! it. These are the only two ways a refusal or a list writes such text.
//!
//! One policy decides what must not reach a terminal as itself: [`tongs_tui::is_terminal_hazard`], the predicate the
//! UI's own text cleaning uses. The model's own text, which a run writes on standard output, follows it too where a
//! person's terminal reads it ([`Stdout`]); a JSON line on standard error follows it on every stream
//! ([`stderr_json_line`]).

use std::borrow::Cow;
use std::fmt::Write as _;

use tongs_tui::is_terminal_hazard;

/// `text` with every character that must not reach a terminal raw written out (`\n`, `\u{1b}`, `\u{202e}`) and every
/// backslash doubled, so that it is one line, a terminal acts on none of it, and a line break and the two characters
/// `\n` print differently. Text with neither is returned as it is.
pub(crate) fn inert(text: &str) -> Cow<'_, str> {
    written_out(text, true)
}

/// `text` as a line of a file the person wrote is printed back: every character that must not reach a terminal raw
/// written out, and the backslashes kept as they are (a note holds a command or a path as typed).
pub(crate) fn as_written(text: &str) -> Cow<'_, str> {
    written_out(text, false)
}

/// [`inert`], with the backslash doubled only when `double_backslash`: a Windows path keeps its separators.
fn written_out(text: &str, double_backslash: bool) -> Cow<'_, str> {
    let changes = |c: char| is_terminal_hazard(c) || (double_backslash && c == '\\');
    if !text.chars().any(changes) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if c == '\\' && double_backslash {
            out.push_str("\\\\");
        } else if is_terminal_hazard(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// Where a command's standard output goes, read once where the process is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stdout {
    /// A terminal: a person's screen acts on the bytes it is sent, so the text a model wrote is written out
    /// ([`Stdout::text`]) before it is printed.
    Terminal,
    /// A pipe, a file or a service: the text is written exactly as it is, which is what a script that reads the answer
    /// relies on.
    Elsewhere,
}

impl Stdout {
    /// The model's text as it is written on standard output: on a terminal, every character that must not reach it raw
    /// written out (`\u{1b}`), the line feed and the tab kept; anywhere else, as it is.
    pub(crate) fn text(self, text: &str) -> Cow<'_, str> {
        match self {
            Self::Terminal => answer(text),
            Self::Elsewhere => Cow::Borrowed(text),
        }
    }
}

impl Stdout {
    /// One line of JSON as it is written on standard output: on a terminal, every character that must not reach it raw
    /// that JSON may hold raw (DEL, the C1 controls and the bidirectional overrides: `serde_json` escapes the C0 range and
    /// no more) written as its `\uXXXX` escape, which a parser reads back as the same string; anywhere else, as it is.
    pub(crate) fn json_line(self, line: &str) -> Cow<'_, str> {
        match self {
            Self::Terminal => json_written_out(line),
            Self::Elsewhere => Cow::Borrowed(line),
        }
    }
}

/// One line of JSON as it is written on standard error: every character that must not reach a terminal raw that JSON may
/// hold raw written as its `\uXXXX` escape, on every stream, which is what [`Stdout::json_line`] does on a terminal.
///
/// Standard output is left as it is off a terminal because a script reads the answer there as the model wrote it. Standard
/// error is a run's own stream: its rows and the paths in its refusals are written out without asking whether a terminal
/// is there, and what was captured from it is shown to a person as a matter of course. A reader of these lines loses
/// nothing: a parser reads the escape as the same character, and the C0 controls never were on a line as themselves.
pub(crate) fn stderr_json_line(line: &str) -> Cow<'_, str> {
    json_written_out(line)
}

/// One line of JSON with every character that must not reach a terminal raw that JSON may hold raw written as its
/// `\uXXXX` escape. A line with none is returned as it is.
fn json_written_out(line: &str) -> Cow<'_, str> {
    if !line.chars().any(is_terminal_hazard) {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len() + 8);
    for c in line.chars() {
        if is_terminal_hazard(c) {
            // Every such character is in the Basic Multilingual Plane: one four-digit escape.
            write!(out, "\\u{:04x}", u32::from(c)).ok();
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// `text` as an answer is printed on a terminal: [`as_written`], except that a line feed and a tab, which an answer is
/// made of and which move nothing a person did not expect, stay.
fn answer(text: &str) -> Cow<'_, str> {
    let kept = |c: char| c == '\n' || c == '\t';
    if !text.chars().any(|c| is_terminal_hazard(c) && !kept(c)) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if is_terminal_hazard(c) && !kept(c) {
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
    /// `sh`, `bash`, `zsh` and the like: single quotes, and `$'…'` for text with a character that must not be printed
    /// raw.
    Posix,
    /// `PowerShell` only: a single-quoted string literal. Nothing is claimed of `cmd`, which reads quotes by other
    /// rules.
    PowerShell,
}

impl Shell {
    /// The shell of the machine this build runs on.
    pub(crate) const HOST: Self = if cfg!(windows) {
        Self::PowerShell
    } else {
        Self::Posix
    };
}

/// The characters `PowerShell` reads as a single quote: the ASCII one and the four typographic ones, each of which
/// closes a single-quoted string unless it is written twice.
const POWERSHELL_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];

/// `text` as one argument of a command printed for `shell`: as it is when no shell would split or expand it, else
/// quoted. The result is always one line with no character that must not be printed raw (see the module's policy).
///
/// For a POSIX shell it reads back as exactly `text`, such a character included (`$'…'` with each of its UTF-8 bytes
/// written `\xHH`, which `bash` (3.2 too), `zsh` and `ksh` read; a hex digit right after one is written as `\xHH` too,
/// because `ksh` takes every hex digit after `\x`, not two).
///
/// For `PowerShell` the claim is the language's rule for a single-quoted string: its characters are literal, and each
/// single-quote character is written twice. A character that must not be printed raw is written out (`\n`) and is not
/// read back as itself, and a backslash is a path separator, not an escape. This is tested here by parsing that rule,
/// not by running `PowerShell`.
pub(crate) fn argument(text: &str, shell: Shell) -> Cow<'_, str> {
    let plain = |c: char| match shell {
        Shell::Posix => c.is_ascii_alphanumeric() || "_.,:/@%+=-".contains(c),
        // A comma makes an array and an `@` starts a splat in `PowerShell`: neither is a plain word there.
        Shell::PowerShell => c.is_ascii_alphanumeric() || "_.:\\/-".contains(c),
    };
    if !text.is_empty() && text.chars().all(plain) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(match shell {
        Shell::Posix => posix_quoted(text),
        Shell::PowerShell => powershell_quoted(text),
    })
}

/// `text` as a POSIX shell word: in single quotes, a single quote closing, escaped and reopening them; with a character
/// that must not be printed raw in it, in `$'…'` with each written as an escape the shell reads.
fn posix_quoted(text: &str) -> String {
    if !text.chars().any(is_terminal_hazard) {
        return format!("'{}'", text.replace('\'', "'\\''"));
    }
    let mut out = String::from("$'");
    // Whether the last thing written is a `\xHH`: `ksh` reads every hex digit after `\x`, not two, so a hex digit that
    // follows one is written as `\xHH` too and is never taken for part of it.
    let mut after_hex = false;
    for c in text.chars() {
        let named = match c {
            '\'' => Some("\\'"),
            '\\' => Some("\\\\"),
            '\n' => Some("\\n"),
            '\t' => Some("\\t"),
            '\r' => Some("\\r"),
            _ => None,
        };
        if let Some(named) = named {
            out.push_str(named);
            after_hex = false;
        } else if is_terminal_hazard(c) || (after_hex && c.is_ascii_hexdigit()) {
            // Each UTF-8 byte as `\xHH`: `bash` 3.2 reads no `\u`.
            let mut bytes = [0_u8; 4];
            for byte in c.encode_utf8(&mut bytes).bytes() {
                // Writing to a `String` cannot fail.
                write!(out, "\\x{byte:02x}").ok();
            }
            after_hex = true;
        } else {
            out.push(c);
            after_hex = false;
        }
    }
    out.push('\'');
    out
}

/// `text` as a `PowerShell` single-quoted string: each single-quote character twice, and a character that must not be
/// printed raw written out.
fn powershell_quoted(text: &str) -> String {
    let mut out = String::from("'");
    for c in written_out(text, false).chars() {
        out.push(c);
        if POWERSHELL_QUOTES.contains(&c) {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests;
