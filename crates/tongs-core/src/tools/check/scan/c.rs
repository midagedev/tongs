//! C, C++, Java and Go: line and block comments, strings, raw strings and text blocks, character literals, and brackets.
//!
//! C and C++ add the preprocessor: a directive's own line holds no bracket the scan counts (`#define BEGIN {` is legal),
//! `#error` and `#warning` lines are skipped whole (they hold apostrophes), and a file whose bracket trouble could come
//! from a conditional that splits a bracket across `#else` is unsure. A `'` is a character literal, or the separator of a
//! number (`1'000`); anything else after a `'` makes the scan unsure.

use super::{Brackets, Cursor, Problem, Scanned, is_ident_char, is_ident_start};
use crate::tools::check::finding::{Region, Until};
use crate::tools::check::lang::Lang;

/// The longest escape a character literal holds after its backslash and escaped character (`\U0001f600`).
const ESCAPE_TAIL: usize = 10;

/// The longest delimiter a C++ raw string has.
const RAW_DELIMITER: usize = 16;

struct Lexer<'a> {
    cur: Cursor<'a>,
    lang: Lang,
    brackets: Brackets,
    /// Inside a preprocessor directive's logical line.
    directive: bool,
    /// An `#else` or `#elif` was seen.
    conditional: bool,
}

/// Scans C, C++, Java or Go source.
pub(super) fn scan(lang: Lang, text: &str) -> Scanned {
    let mut lexer = Lexer {
        cur: Cursor::new(text),
        lang,
        brackets: Brackets::default(),
        directive: false,
        conditional: false,
    };
    lexer.run()
}

impl Lexer<'_> {
    fn run(&mut self) -> Scanned {
        while let Some(c) = self.cur.bump() {
            if let Some(done) = self.step(c) {
                return done;
            }
        }
        let brackets = std::mem::take(&mut self.brackets);
        match brackets.finish() {
            Scanned::Found(_) if self.conditional => Scanned::Unsure,
            done @ (Scanned::Clean | Scanned::Unsure | Scanned::Found(_)) => done,
        }
    }

    /// One character; `Some` when the scan is over.
    fn step(&mut self, c: char) -> Option<Scanned> {
        match c {
            '\n' => {
                if self.directive && !self.cur.continued() {
                    self.directive = false;
                }
                None
            }
            '/' if self.cur.peek() == Some('/') => {
                self.cur.skip_line();
                None
            }
            '/' if self.cur.peek() == Some('*') => {
                let line = self.cur.line();
                self.cur.bump();
                if self.cur.skip_through("*/") {
                    None
                } else {
                    Some(Scanned::one(Problem::Open {
                        region: Region::BlockComment,
                        line,
                        until: Until::EndOfFile,
                    }))
                }
            }
            '#' if self.lang == Lang::C && self.cur.blank_before_last() => self.directive_start(),
            '"' => self.string(),
            '`' if self.lang == Lang::Go => self.go_raw(),
            '\'' => self.char_literal(),
            '(' | '[' | '{' => {
                if !self.directive {
                    self.brackets.open(c, self.cur.line());
                }
                None
            }
            ')' | ']' | '}' => {
                if self.directive {
                    return None;
                }
                self.brackets
                    .close(c, self.cur.line())
                    .err()
                    .map(|problem| self.settle(problem))
            }
            c if c.is_ascii_digit() => {
                self.number();
                None
            }
            c if is_ident_start(c) => self.word(c),
            _ => None,
        }
    }

    /// A bracket problem that a conditional may explain is not sure.
    fn settle(&self, problem: Problem) -> Scanned {
        if self.conditional {
            Scanned::Unsure
        } else {
            Scanned::one(problem)
        }
    }

    /// The word after a `#` that starts a line.
    fn directive_start(&mut self) -> Option<Scanned> {
        self.cur.take_while(|c| c == ' ' || c == '\t');
        let name = self.cur.take_while(char::is_alphabetic);
        match name {
            "error" | "warning" => self.skip_logical_line(),
            "else" | "elif" | "elifdef" | "elifndef" => {
                self.conditional = true;
                self.directive = true;
            }
            "if" => {
                let condition = self.cur.rest().lines().next().unwrap_or("");
                if condition.trim() == "0" {
                    return Some(Scanned::Unsure);
                }
                self.directive = true;
            }
            _ => self.directive = true,
        }
        None
    }

    /// Takes the rest of a directive's logical line: its line and the lines a backslash joins to it.
    fn skip_logical_line(&mut self) {
        loop {
            self.cur.skip_line();
            if self.cur.continued_here() {
                self.cur.bump();
            } else {
                return;
            }
        }
    }

    /// A number: digits, letters, dots and, in C++, `'` between two of them.
    fn number(&mut self) {
        loop {
            self.cur.take_while(|c| is_ident_char(c) || c == '.');
            let separator = self.cur.peek() == Some('\'')
                && self.cur.peek2().is_some_and(char::is_alphanumeric)
                && self.lang == Lang::C;
            if !separator {
                return;
            }
            self.cur.bump();
        }
    }

    /// A word: an identifier, or the prefix of a C++ raw string.
    fn word(&mut self, first: char) -> Option<Scanned> {
        let mut word = String::from(first);
        word.push_str(self.cur.take_while(is_ident_char));
        let raw = self.lang == Lang::C
            && matches!(word.as_str(), "R" | "LR" | "uR" | "UR" | "u8R")
            && self.cur.peek() == Some('"');
        if raw {
            self.cur.bump();
            return self.raw_string();
        }
        None
    }

    /// The rest of a C++ raw string after `R"`: `delimiter(` … `)delimiter"`.
    fn raw_string(&mut self) -> Option<Scanned> {
        let line = self.cur.line();
        let delimiter = self
            .cur
            .take_while(|c| !matches!(c, '(' | ')' | '"' | '\\' | ' ' | '\n'));
        if delimiter.len() > RAW_DELIMITER || !self.cur.eat('(') {
            return Some(Scanned::Unsure);
        }
        let closing = format!("){delimiter}\"");
        if self.cur.skip_through(&closing) {
            None
        } else {
            Some(Scanned::one(Problem::Open {
                region: Region::RawString,
                line,
                until: Until::EndOfFile,
            }))
        }
    }

    /// The rest of a Go raw string after its backquote: no escapes, any lines.
    fn go_raw(&mut self) -> Option<Scanned> {
        let line = self.cur.line();
        if self.cur.skip_through("`") {
            None
        } else {
            Some(Scanned::one(Problem::Open {
                region: Region::RawString,
                line,
                until: Until::EndOfFile,
            }))
        }
    }

    /// The rest of a string after its `"`: a Java text block, or a string that ends on its line.
    fn string(&mut self) -> Option<Scanned> {
        let line = self.cur.line();
        if self.lang == Lang::Java && self.cur.starts_with("\"\"") {
            self.cur.bump();
            self.cur.bump();
            return self.text_block(line);
        }
        loop {
            match self.cur.bump() {
                None => {
                    return Some(Scanned::one(Problem::Open {
                        region: Region::String,
                        line,
                        until: Until::EndOfFile,
                    }));
                }
                Some('\\') => {
                    if self.cur.eat('\r') {
                        self.cur.eat('\n');
                    } else {
                        self.cur.bump();
                    }
                }
                Some('\n') => {
                    return Some(Scanned::one(Problem::Open {
                        region: Region::String,
                        line,
                        until: Until::EndOfLine,
                    }));
                }
                Some('"') => return None,
                Some(_) => {}
            }
        }
    }

    /// The rest of a Java text block after its opening `"""`.
    fn text_block(&mut self, line: usize) -> Option<Scanned> {
        loop {
            match self.cur.bump() {
                None => {
                    return Some(Scanned::one(Problem::Open {
                        region: Region::TextBlock,
                        line,
                        until: Until::EndOfFile,
                    }));
                }
                Some('\\') => {
                    self.cur.bump();
                }
                Some('"') if self.cur.eat_str("\"\"") => return None,
                Some(_) => {}
            }
        }
    }

    /// The rest of a character literal after its `'`.
    fn char_literal(&mut self) -> Option<Scanned> {
        if self.cur.eat('\\') {
            self.cur.bump();
            for _ in 0..ESCAPE_TAIL {
                match self.cur.bump() {
                    Some('\'') => return None,
                    Some('\n') | None => return Some(Scanned::Unsure),
                    Some(_) => {}
                }
            }
            return Some(Scanned::Unsure);
        }
        match (self.cur.bump(), self.cur.bump()) {
            (Some(c), Some('\'')) if c != '\n' && c != '\'' => None,
            _ => Some(Scanned::Unsure),
        }
    }
}
