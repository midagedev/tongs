//! Python: comments, single and triple-quoted strings with their prefixes, f-strings, and brackets.
//!
//! An f-string is read as a plain string whose `{}` fields are counted. A quote that ends the string while a field is
//! open (Python 3.12 allows the same quote inside a field) or a line break inside a field makes the scan unsure.

use super::{Brackets, Cursor, Problem, Scanned, is_ident_char, is_ident_start};
use crate::tools::check::finding::{Region, Until};

/// The letters that may stand before a quote, lowercased.
const PREFIXES: &[&str] = &["r", "u", "b", "f", "br", "rb", "fr", "rf"];

/// Scans Python source.
pub(super) fn scan(text: &str) -> Scanned {
    let mut cur = Cursor::new(text);
    let mut brackets = Brackets::default();
    while let Some(c) = cur.bump() {
        match c {
            '#' => cur.skip_line(),
            '"' | '\'' => {
                if let Some(done) = string(&mut cur, c, false) {
                    return done;
                }
            }
            '(' | '[' | '{' => brackets.open(c, cur.line()),
            ')' | ']' | '}' => {
                if let Err(problem) = brackets.close(c, cur.line()) {
                    return Scanned::one(problem);
                }
            }
            c if c.is_ascii_digit() => {
                cur.take_while(|c| is_ident_char(c) || c == '.');
            }
            c if is_ident_start(c) => {
                let mut word = String::from(c);
                word.push_str(cur.take_while(is_ident_char));
                let quote = cur.peek().filter(|next| *next == '"' || *next == '\'');
                let lowered = word.to_ascii_lowercase();
                if let Some(quote) = quote
                    && PREFIXES.contains(&lowered.as_str())
                {
                    cur.bump();
                    if let Some(done) = string(&mut cur, quote, lowered.contains('f')) {
                        return done;
                    }
                }
            }
            _ => {}
        }
    }
    brackets.finish()
}

/// The rest of a string whose opening `quote` was taken: `None` when it closed, else how the scan ends.
fn string(cur: &mut Cursor<'_>, quote: char, fstring: bool) -> Option<Scanned> {
    let line = cur.line();
    let triple = cur.starts_with(if quote == '"' { "\"\"" } else { "''" });
    if triple {
        cur.bump();
        cur.bump();
    }
    let region = if triple {
        Region::TripleQuote
    } else {
        Region::String
    };
    let mut fields = 0u32;
    loop {
        let Some(c) = cur.bump() else {
            return Some(Scanned::one(Problem::Open {
                region,
                line,
                until: Until::EndOfFile,
            }));
        };
        match c {
            '\\' => {
                if cur.eat('\r') {
                    cur.eat('\n');
                } else {
                    cur.bump();
                }
            }
            c if c == quote => {
                if fstring && fields > 0 {
                    return Some(Scanned::Unsure);
                }
                if !triple {
                    return None;
                }
                let closing = if quote == '"' { "\"\"" } else { "''" };
                if cur.eat_str(closing) {
                    return None;
                }
            }
            '\n' if !triple => {
                if fstring && fields > 0 {
                    return Some(Scanned::Unsure);
                }
                return Some(Scanned::one(Problem::Open {
                    region,
                    line,
                    until: Until::EndOfLine,
                }));
            }
            '{' if fstring => {
                if fields == 0 && cur.peek() == Some('{') {
                    cur.bump();
                } else {
                    fields += 1;
                }
            }
            '}' if fstring => {
                if fields > 0 {
                    fields -= 1;
                } else if cur.peek() == Some('}') {
                    cur.bump();
                } else {
                    return Some(Scanned::Unsure);
                }
            }
            _ => {}
        }
    }
}
