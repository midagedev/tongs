use super::{Brackets, Cursor, Problem, Scanned, is_ident_char, is_ident_start};
use crate::tools::check::finding::{Region, Until};

const ESCAPE_TAIL: usize = 10;

pub(super) fn scan(text: &str) -> Scanned {
    let mut cur = Cursor::new(text);
    let mut brackets = Brackets::default();
    while let Some(c) = cur.bump() {
        let step = match c {
            '/' if cur.peek() == Some('/') => {
                cur.skip_line();
                None
            }
            '/' if cur.peek() == Some('*') => {
                cur.bump();
                block_comment(&mut cur)
            }
            '"' => string(&mut cur),
            '\'' => char_or_lifetime(&mut cur),
            '(' | '[' | '{' => {
                brackets.open(c, cur.line());
                None
            }
            ')' | ']' | '}' => brackets.close(c, cur.line()).err().map(Scanned::one),
            c if is_ident_start(c) => word(&mut cur, c),
            _ => None,
        };
        if let Some(done) = step {
            return done;
        }
    }
    brackets.finish()
}

fn block_comment(cur: &mut Cursor<'_>) -> Option<Scanned> {
    let line = cur.line();
    let mut depth = 1u32;
    while depth > 0 {
        match cur.bump() {
            None => {
                return Some(Scanned::one(Problem::Open {
                    region: Region::BlockComment,
                    line,
                    until: Until::EndOfFile,
                }));
            }
            Some('*') if cur.eat('/') => depth -= 1,
            Some('/') if cur.eat('*') => depth += 1,
            Some(_) => {}
        }
    }
    None
}

fn string(cur: &mut Cursor<'_>) -> Option<Scanned> {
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
                cur.bump();
            }
            Some('"') => return None,
            Some(_) => {}
        }
    }
}

fn word(cur: &mut Cursor<'_>, first: char) -> Option<Scanned> {
    let mut word = String::from(first);
    word.push_str(cur.take_while(is_ident_char));
    match (word.as_str(), cur.peek()) {
        ("r" | "br" | "cr", Some('"' | '#')) => raw(cur),
        ("b" | "c", Some('"')) => {
            cur.bump();
            string(cur)
        }
        ("b", Some('\'')) => {
            cur.bump();
            char_literal(cur)
        }
        _ => None,
    }
}

fn raw(cur: &mut Cursor<'_>) -> Option<Scanned> {
    let line = cur.line();
    let hashes = cur.take_while(|c| c == '#').len();
    if !cur.eat('"') {
        return if hashes == 1 && cur.peek().is_some_and(is_ident_start) {
            cur.take_while(is_ident_char);
            None
        } else {
            Some(Scanned::Unsure)
        };
    }
    let closing = format!("\"{}", "#".repeat(hashes));
    if cur.skip_through(&closing) {
        None
    } else {
        Some(Scanned::one(Problem::Open {
            region: Region::RawString,
            line,
            until: Until::EndOfFile,
        }))
    }
}

fn char_or_lifetime(cur: &mut Cursor<'_>) -> Option<Scanned> {
    match (cur.peek(), cur.peek2()) {
        (Some('\\'), _) => char_literal(cur),
        (Some(c), Some('\'')) if c != '\'' => {
            cur.bump();
            cur.bump();
            None
        }
        (Some(c), _) if is_ident_start(c) => {
            cur.take_while(is_ident_char);
            None
        }
        _ => Some(Scanned::Unsure),
    }
}

fn char_literal(cur: &mut Cursor<'_>) -> Option<Scanned> {
    if cur.eat('\\') {
        cur.bump();
        for _ in 0..ESCAPE_TAIL {
            match cur.bump() {
                Some('\'') => return None,
                Some('\n') | None => return Some(Scanned::Unsure),
                Some(_) => {}
            }
        }
        return Some(Scanned::Unsure);
    }
    match (cur.bump(), cur.bump()) {
        (Some(c), Some('\'')) if c != '\n' => None,
        _ => Some(Scanned::Unsure),
    }
}
