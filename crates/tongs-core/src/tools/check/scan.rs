//! The built-in scanner: a token-level balance check of one file, with the lexing rules of its language.
//!
//! It reads brackets, quotes, comments and the other regions that open and must close, and reports only what it is sure
//! of: an opener never closed, a closer with nothing open, a closer of another kind, and a string, comment or other
//! region that runs out before it closes (the sign of a write that was cut off). Anything else is not its business: no
//! adjacency rule, no arity rule, no name rule.
//!
//! "Sure" is kept by one rule: a construct the lexer cannot tell apart with certainty (a `/` that may start a regular
//! expression, a heredoc, a `'` that may be a lifetime or a digit separator, JSX) makes the scan [`Scanned::Unsure`] for
//! the whole file, and a scan that is unsure reports nothing, whatever it saw before. A language has one lexer here, and
//! the lexers share only the [`Cursor`] and the bracket stack.

mod c;
mod css;
mod html;
pub(super) use html::{Script, markup_only, scripts};
mod js;
mod json;
mod python;
mod rust;
mod shell;

use super::finding::Problem;
use super::lang::Lang;

/// What a scan came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Scanned {
    /// Everything that opened was closed, as far as the lexer is sure.
    Clean,
    /// The lexer met something it cannot tell apart with certainty: it says nothing about the file.
    Unsure,
    /// What the lexer is sure of, at least one problem.
    Found(Vec<Problem>),
}

impl Scanned {
    /// A scan that found exactly `problem`.
    fn one(problem: Problem) -> Self {
        Self::Found(vec![problem])
    }
}

/// Scans `text` as `lang`.
pub(crate) fn scan(lang: Lang, text: &str) -> Scanned {
    match lang {
        Lang::Js | Lang::Ts => js::scan(text),
        Lang::Json => json::scan(text),
        Lang::Css => css::scan(text),
        Lang::C | Lang::Java | Lang::Go => c::scan(lang, text),
        Lang::Rust => rust::scan(text),
        Lang::Python => python::scan(text),
        Lang::Shell => shell::scan(text),
        Lang::Html => html::scan(text),
    }
}

/// The first problem a scan noted. A scan goes on after a problem that does not end it (a stray closer, a string that
/// ends at its line) so that a construct it cannot tell apart further down still makes the whole scan unsure: what is
/// reported is the first problem, and only when the scan ends sure.
#[derive(Debug, Default)]
struct First(Option<Problem>);

impl First {
    /// Keeps `problem` unless an earlier one is kept.
    fn note(&mut self, problem: Problem) {
        if self.0.is_none() {
            self.0 = Some(problem);
        }
    }

    /// The scan's result when it ends: the first problem noted, else `rest`.
    fn conclude(&mut self, rest: Scanned) -> Scanned {
        match self.0.take() {
            Some(problem) => Scanned::one(problem),
            None => rest,
        }
    }
}

/// A position in a text, read a character at a time, with the line it is on.
#[derive(Clone, Debug)]
struct Cursor<'a> {
    text: &'a str,
    at: usize,
    line: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            line: 1,
        }
    }

    /// The 1-based line the next character is on.
    const fn line(&self) -> usize {
        self.line
    }

    /// The text from here on.
    fn rest(&self) -> &'a str {
        self.text.get(self.at..).unwrap_or("")
    }

    /// The next character.
    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// The character after the next one.
    fn peek2(&self) -> Option<char> {
        self.rest().chars().nth(1)
    }

    /// The character before this position.
    fn before(&self) -> Option<char> {
        self.text
            .get(..self.at)
            .and_then(|done| done.chars().next_back())
    }

    /// Takes the next character.
    fn bump(&mut self) -> Option<char> {
        let next = self.peek()?;
        self.at += next.len_utf8();
        if next == '\n' {
            self.line += 1;
        }
        Some(next)
    }

    /// Takes the next character when it is `wanted`.
    fn eat(&mut self, wanted: char) -> bool {
        if self.peek() == Some(wanted) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Whether the text from here starts with `prefix`.
    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    /// Takes `prefix` when the text from here starts with it.
    fn eat_str(&mut self, prefix: &str) -> bool {
        if !self.starts_with(prefix) {
            return false;
        }
        self.advance(prefix.len());
        true
    }

    /// Moves `bytes` forward; `bytes` must end on a character boundary, which every caller takes from a match.
    fn advance(&mut self, bytes: usize) {
        let passed = self.rest().get(..bytes).unwrap_or("");
        self.line += passed.matches('\n').count();
        self.at += passed.len();
    }

    /// Takes everything up to and including the next `needle`; false when there is none, with the rest taken.
    fn skip_through(&mut self, needle: &str) -> bool {
        if let Some(found) = self.rest().find(needle) {
            self.advance(found + needle.len());
            true
        } else {
            self.advance(self.rest().len());
            false
        }
    }

    /// Takes everything up to the end of the line, not the line break itself.
    fn skip_line(&mut self) {
        let end = self.rest().find('\n').unwrap_or(self.rest().len());
        self.advance(end);
    }

    /// The text before the character just taken.
    fn text_before_last(&self) -> &'a str {
        let last = self.before().map_or(0, char::len_utf8);
        self.text.get(..self.at - last).unwrap_or("")
    }

    /// Whether only blanks stand between the start of the line and the character just taken.
    fn blank_before_last(&self) -> bool {
        let done = self.text_before_last();
        let line_start = done.rfind('\n').map_or(0, |at| at + 1);
        done.get(line_start..)
            .is_some_and(|since| since.chars().all(|c| c == ' ' || c == '\t'))
    }

    /// Whether the line that ended with the line break just taken was joined to the next by a backslash.
    fn continued(&self) -> bool {
        joined(self.text_before_last())
    }

    /// Whether the line break next is joined to the following line by a backslash.
    fn continued_here(&self) -> bool {
        self.peek() == Some('\n') && self.text.get(..self.at).is_some_and(joined)
    }

    /// Takes characters while `keep` holds, and returns them.
    fn take_while(&mut self, keep: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let end = rest
            .char_indices()
            .find(|(_, c)| !keep(*c))
            .map_or(rest.len(), |(at, _)| at);
        self.advance(end);
        rest.get(..end).unwrap_or("")
    }
}

/// Whether `before` ends in a backslash, with a carriage return after it or not: the end of a line that is joined to the
/// next.
fn joined(before: &str) -> bool {
    before.strip_suffix('\r').unwrap_or(before).ends_with('\\')
}

/// An opened bracket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Opener {
    ch: char,
    line: usize,
}

/// The bracket that closes `opener`.
const fn closer_of(opener: char) -> char {
    match opener {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

/// The open brackets of a scan, innermost last.
#[derive(Debug, Default)]
struct Brackets(Vec<Opener>);

impl Brackets {
    fn open(&mut self, ch: char, line: usize) {
        self.0.push(Opener { ch, line });
    }

    /// Closes the innermost bracket with `closer`, or says what is wrong.
    fn close(&mut self, closer: char, line: usize) -> Result<Opener, Problem> {
        match self.0.pop() {
            Some(open) if closer_of(open.ch) == closer => Ok(open),
            Some(open) => Err(Problem::Mismatch {
                closer,
                line,
                opener: open.ch,
                opened: open.line,
            }),
            None => Err(Problem::Stray { closer, line }),
        }
    }

    /// The end of the text: clean, or every opener that is still open, outermost first.
    fn finish(self) -> Scanned {
        if self.0.is_empty() {
            return Scanned::Clean;
        }
        Scanned::Found(
            self.0
                .into_iter()
                .map(|open| Problem::Unclosed {
                    opener: open.ch,
                    line: open.line,
                })
                .collect(),
        )
    }
}

/// Whether `c` may start an identifier.
fn is_ident_start(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphabetic()
}

/// Whether `c` may continue an identifier.
fn is_ident_char(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphanumeric()
}

#[cfg(test)]
mod tests;
