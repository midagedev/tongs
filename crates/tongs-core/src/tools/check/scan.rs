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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Scanned {
    Clean,
    Unsure,
    Found(Vec<Problem>),
}

impl Scanned {
    fn one(problem: Problem) -> Self {
        Self::Found(vec![problem])
    }
}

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

#[derive(Debug, Default)]
struct First(Option<Problem>);

impl First {
    fn note(&mut self, problem: Problem) {
        if self.0.is_none() {
            self.0 = Some(problem);
        }
    }

    fn conclude(&mut self, rest: Scanned) -> Scanned {
        match self.0.take() {
            Some(problem) => Scanned::one(problem),
            None => rest,
        }
    }
}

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

    const fn line(&self) -> usize {
        self.line
    }

    fn rest(&self) -> &'a str {
        self.text.get(self.at..).unwrap_or("")
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn peek2(&self) -> Option<char> {
        self.rest().chars().nth(1)
    }

    fn before(&self) -> Option<char> {
        self.text
            .get(..self.at)
            .and_then(|done| done.chars().next_back())
    }

    fn bump(&mut self) -> Option<char> {
        let next = self.peek()?;
        self.at += next.len_utf8();
        if next == '\n' {
            self.line += 1;
        }
        Some(next)
    }

    fn eat(&mut self, wanted: char) -> bool {
        if self.peek() == Some(wanted) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    fn eat_str(&mut self, prefix: &str) -> bool {
        if !self.starts_with(prefix) {
            return false;
        }
        self.advance(prefix.len());
        true
    }

    fn advance(&mut self, bytes: usize) {
        let passed = self.rest().get(..bytes).unwrap_or("");
        self.line += passed.matches('\n').count();
        self.at += passed.len();
    }

    fn skip_through(&mut self, needle: &str) -> bool {
        if let Some(found) = self.rest().find(needle) {
            self.advance(found + needle.len());
            true
        } else {
            self.advance(self.rest().len());
            false
        }
    }

    fn skip_line(&mut self) {
        let end = self.rest().find('\n').unwrap_or(self.rest().len());
        self.advance(end);
    }

    fn text_before_last(&self) -> &'a str {
        let last = self.before().map_or(0, char::len_utf8);
        self.text.get(..self.at - last).unwrap_or("")
    }

    fn blank_before_last(&self) -> bool {
        let done = self.text_before_last();
        let line_start = done.rfind('\n').map_or(0, |at| at + 1);
        done.get(line_start..)
            .is_some_and(|since| since.chars().all(|c| c == ' ' || c == '\t'))
    }

    fn continued(&self) -> bool {
        joined(self.text_before_last())
    }

    fn continued_here(&self) -> bool {
        self.peek() == Some('\n') && self.text.get(..self.at).is_some_and(joined)
    }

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

fn joined(before: &str) -> bool {
    before.strip_suffix('\r').unwrap_or(before).ends_with('\\')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Opener {
    ch: char,
    line: usize,
}

const fn closer_of(opener: char) -> char {
    match opener {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

#[derive(Debug, Default)]
struct Brackets(Vec<Opener>);

impl Brackets {
    fn open(&mut self, ch: char, line: usize) {
        self.0.push(Opener { ch, line });
    }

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

fn is_ident_start(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphabetic()
}

fn is_ident_char(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphanumeric()
}

#[cfg(test)]
mod tests;
