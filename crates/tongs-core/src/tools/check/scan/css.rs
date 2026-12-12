//! CSS: block comments, strings that end on their line, `url(` with an unquoted address, and brackets.

use super::{Brackets, Cursor, Problem, Scanned, is_ident_char};
use crate::tools::check::finding::{Region, Until};

/// Scans a style sheet.
pub(super) fn scan(text: &str) -> Scanned {
    let mut cur = Cursor::new(text);
    let mut brackets = Brackets::default();
    while let Some(c) = cur.bump() {
        match c {
            '/' if cur.peek() == Some('*') => {
                let line = cur.line();
                cur.bump();
                if !cur.skip_through("*/") {
                    return Scanned::one(Problem::Open {
                        region: Region::BlockComment,
                        line,
                        until: Until::EndOfFile,
                    });
                }
            }
            '"' | '\'' => {
                if let Some(done) = string(&mut cur, c) {
                    return done;
                }
            }
            '(' => {
                let line = cur.line();
                if after_url(&cur) {
                    cur.take_while(|c| c == ' ' || c == '\t');
                    if !matches!(cur.peek(), Some('"' | '\'')) {
                        cur.take_while(|c| c != ')');
                        if !cur.eat(')') {
                            return Scanned::one(Problem::Unclosed { opener: '(', line });
                        }
                        continue;
                    }
                }
                brackets.open('(', line);
            }
            '[' | '{' => brackets.open(c, cur.line()),
            ')' | ']' | '}' => {
                if let Err(problem) = brackets.close(c, cur.line()) {
                    return Scanned::one(problem);
                }
            }
            _ => {}
        }
    }
    brackets.finish()
}

/// The rest of a string in `quote`, which a line break ends.
fn string(cur: &mut Cursor<'_>, quote: char) -> Option<Scanned> {
    let line = cur.line();
    loop {
        match cur.bump() {
            None => {
                return Some(Scanned::one(Problem::Open {
                    region: Region::String,
                    line,
                    until: Until::EndOfFile,
                }));
            }
            Some('\\') => {
                if cur.eat('\r') {
                    cur.eat('\n');
                } else {
                    cur.bump();
                }
            }
            Some('\n') => {
                return Some(Scanned::one(Problem::Open {
                    region: Region::String,
                    line,
                    until: Until::EndOfLine,
                }));
            }
            Some(c) if c == quote => return None,
            Some(_) => {}
        }
    }
}

/// Whether the `(` just taken follows the word `url`.
fn after_url(cur: &Cursor<'_>) -> bool {
    let done = cur.text_before_last();
    let Some(head) = done.len().checked_sub(3).and_then(|at| done.get(at..)) else {
        return false;
    };
    let before = done
        .get(..done.len() - 3)
        .and_then(|rest| rest.chars().next_back());
    head.eq_ignore_ascii_case("url") && !before.is_some_and(is_ident_char)
}
