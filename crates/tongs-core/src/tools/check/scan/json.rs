//! JSON, read by the strict parser. A file that holds comments or trailing commas (JSON with comments, which editors
//! and tools such as `tsconfig.json` accept) is read again with them blanked out, and is not reported when that parses.

use serde::Deserialize;
use serde::de::IgnoredAny;

use super::{Problem, Scanned};

/// Scans JSON text.
pub(super) fn scan(text: &str) -> Scanned {
    if text.trim().is_empty() {
        return Scanned::Unsure;
    }
    let Err(strict) = parse(text) else {
        return Scanned::Clean;
    };
    match blanked(text) {
        Some(plain) => match parse(&plain) {
            Ok(()) => Scanned::Unsure,
            Err(error) => report(&error),
        },
        None => report(&strict),
    }
}

/// Reads `text` as one JSON value and nothing after it.
fn parse(text: &str) -> Result<(), serde_json::Error> {
    let mut reader = serde_json::Deserializer::from_str(text);
    IgnoredAny::deserialize(&mut reader)?;
    reader.end()
}

/// The parser's error as a problem. A document nested deeper than the parser reads is not an error of the file.
fn report(error: &serde_json::Error) -> Scanned {
    let shown = error.to_string();
    if shown.contains("recursion limit") {
        return Scanned::Unsure;
    }
    let message = shown
        .rsplit_once(" at line ")
        .map_or(shown.as_str(), |(head, _)| head)
        .to_owned();
    Scanned::one(Problem::Parser {
        line: (error.line() > 0).then_some(error.line()),
        message,
    })
}

/// `text` with its comments and trailing commas replaced by blanks, line breaks kept so that lines stay where they were;
/// `None` when it has neither.
fn blanked(text: &str) -> Option<String> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut changed = false;
    // The place of a comma that only a closing bracket has to follow to be a trailing one.
    let mut comma: Option<usize> = None;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                comma = None;
                out.push(c);
                while let Some(inner) = chars.next() {
                    out.push(inner);
                    if inner == '\\' {
                        if let Some(escaped) = chars.next() {
                            out.push(escaped);
                        }
                    } else if inner == '"' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                changed = true;
                out.push(' ');
                for rest in chars.by_ref() {
                    if rest == '\n' {
                        out.push('\n');
                        break;
                    }
                    out.push(' ');
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                changed = true;
                out.push(' ');
                out.push(' ');
                chars.next();
                let mut last = ' ';
                for rest in chars.by_ref() {
                    out.push(if rest == '\n' { '\n' } else { ' ' });
                    if last == '*' && rest == '/' {
                        break;
                    }
                    last = rest;
                }
            }
            ',' => {
                comma = Some(out.len());
                out.push(c);
            }
            '}' | ']' => {
                if let Some(at) = comma.take()
                    && let Some(slot) = out.get_mut(at)
                {
                    *slot = ' ';
                    changed = true;
                }
                out.push(c);
            }
            c if c.is_whitespace() => out.push(c),
            _ => {
                comma = None;
                out.push(c);
            }
        }
    }
    changed.then(|| out.into_iter().collect())
}
