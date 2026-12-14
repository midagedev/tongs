use std::borrow::Cow;
use std::fmt::{self, Write as _};
use std::io;

use tongs_tui::is_terminal_hazard;

pub(crate) fn best_effort_line(err: &mut dyn io::Write, line: impl fmt::Display) {
    // WHY: a line for the person never changes what happens next, and a standard error that is gone has nowhere to take it.
    writeln!(err, "{line}").ok();
}

pub(crate) fn inert(text: &str) -> Cow<'_, str> {
    written_out(text, true)
}

pub(crate) fn as_written(text: &str) -> Cow<'_, str> {
    written_out(text, false)
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stdout {
    Terminal,
    Elsewhere,
}

impl Stdout {
    pub(crate) fn text(self, text: &str) -> Cow<'_, str> {
        match self {
            Self::Terminal => answer(text),
            Self::Elsewhere => Cow::Borrowed(text),
        }
    }
}

impl Stdout {
    pub(crate) fn json_line(self, line: &str) -> Cow<'_, str> {
        match self {
            Self::Terminal => json_written_out(line),
            Self::Elsewhere => Cow::Borrowed(line),
        }
    }
}

pub(crate) fn stderr_json_line(line: &str) -> Cow<'_, str> {
    json_written_out(line)
}

fn json_written_out(line: &str) -> Cow<'_, str> {
    if !line.chars().any(is_terminal_hazard) {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len() + 8);
    for c in line.chars() {
        if is_terminal_hazard(c) {
            // WHY: every such character is in the Basic Multilingual Plane: one four-digit escape.
            write!(out, "\\u{:04x}", u32::from(c)).ok();
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shell {
    Posix,
    PowerShell,
}

impl Shell {
    pub(crate) const HOST: Self = if cfg!(windows) {
        Self::PowerShell
    } else {
        Self::Posix
    };
}

const POWERSHELL_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];

pub(crate) fn argument(text: &str, shell: Shell) -> Cow<'_, str> {
    let plain = |c: char| match shell {
        Shell::Posix => c.is_ascii_alphanumeric() || "_.,:/@%+=-".contains(c),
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

fn posix_quoted(text: &str) -> String {
    if !text.chars().any(is_terminal_hazard) {
        return format!("'{}'", text.replace('\'', "'\\''"));
    }
    let mut out = String::from("$'");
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
            let mut bytes = [0_u8; 4];
            for byte in c.encode_utf8(&mut bytes).bytes() {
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
