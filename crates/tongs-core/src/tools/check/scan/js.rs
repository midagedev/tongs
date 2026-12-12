//! JavaScript and TypeScript: strings, template literals with `${}` nesting, comments, regular-expression literals and
//! brackets.
//!
//! The one hard part is `/`: it divides, or it starts a regular expression, and which one depends on the token before
//! it. The rule here is the usual one (an operand before it means division, an operator or a keyword that takes an
//! operand means a regular expression), with `)` of an `if`, `while`, `for` or `with` head counted as an operator. What
//! the rule cannot settle (a `/` after the `}` of a block or an object) and what is JSX (`</` and `/>` after an
//! operand) make the whole scan unsure.

use super::{Cursor, First, Opener, Problem, Scanned, closer_of, is_ident_char, is_ident_start};
use crate::tools::check::finding::{Region, Until};

/// Words after which an operand is expected, so a `/` starts a regular expression.
const BEFORE_OPERAND: &[&str] = &[
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
];

/// Words whose parenthesis is a statement head: the `)` that closes it is followed by a statement.
const HEAD: &[&str] = &["if", "while", "for", "with"];

/// What the last token was, as far as a `/` after it is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prev {
    /// Nothing yet.
    Start,
    /// An identifier, a number, a string, a template, a regular expression, `)` or `]`: a `/` divides.
    Operand,
    /// An operator, an opening bracket or a keyword that takes an operand: a `/` starts a regular expression.
    Operator,
    /// A `}`: a block's or an object's, and the next `/` cannot be told.
    BraceEnd,
    /// A `.`: the next word is a property, never a keyword.
    Dot,
}

/// What is open: a bracket, a template literal's body, or a `${` inside one.
#[derive(Clone, Copy, Debug)]
enum Slot {
    Bracket { open: Opener, head: bool },
    Template { line: usize },
    Interp { line: usize },
}

/// Whether the scan goes on or is over.
enum Flow {
    Go,
    Done(Scanned),
}

struct Js<'a> {
    cur: Cursor<'a>,
    stack: Vec<Slot>,
    prev: Prev,
    head: bool,
    first: First,
}

/// Scans JavaScript or TypeScript source.
pub(super) fn scan(text: &str) -> Scanned {
    let mut js = Js {
        cur: Cursor::new(text),
        stack: Vec::new(),
        prev: Prev::Start,
        head: false,
        first: First::default(),
    };
    js.run()
}

impl Js<'_> {
    fn run(&mut self) -> Scanned {
        if self.cur.eat_str("#!") {
            self.cur.skip_line();
        }
        loop {
            let flow = match self.stack.last().copied() {
                Some(Slot::Template { line }) => self.template(line),
                _ => self.code(),
            };
            if let Flow::Done(done) = flow {
                return done;
            }
        }
    }

    /// The end of the scan, at the end of the text: the first problem noted, else `last`.
    fn end(&mut self, last: Scanned) -> Flow {
        Flow::Done(self.first.conclude(last))
    }

    /// One character of a template literal's body.
    fn template(&mut self, opened: usize) -> Flow {
        match self.cur.bump() {
            None => self.end(Scanned::one(Problem::Open {
                region: Region::Template,
                line: opened,
                until: Until::EndOfFile,
            })),
            Some('\\') => {
                self.cur.bump();
                Flow::Go
            }
            Some('`') => {
                self.stack.pop();
                self.prev = Prev::Operand;
                Flow::Go
            }
            Some('$') if self.cur.peek() == Some('{') => {
                let line = self.cur.line();
                self.cur.bump();
                self.stack.push(Slot::Interp { line });
                self.prev = Prev::Operator;
                Flow::Go
            }
            Some(_) => Flow::Go,
        }
    }

    /// One token of code.
    fn code(&mut self) -> Flow {
        let Some(c) = self.cur.bump() else {
            let last = self.finish();
            return self.end(last);
        };
        if c.is_whitespace() {
            return Flow::Go;
        }
        let head = std::mem::take(&mut self.head);
        match c {
            '/' => return self.slash(),
            '"' | '\'' => return self.quoted(c),
            '`' => {
                let line = self.cur.line();
                self.stack.push(Slot::Template { line });
            }
            '(' | '[' | '{' => {
                let open = Opener {
                    ch: c,
                    line: self.cur.line(),
                };
                self.stack.push(Slot::Bracket {
                    open,
                    head: head && c == '(',
                });
                self.prev = Prev::Operator;
            }
            ')' | ']' | '}' => return self.close(c),
            '<' => {
                if self.cur.peek() == Some('/') {
                    return Flow::Done(Scanned::Unsure);
                }
                self.prev = Prev::Operator;
            }
            '.' if self.cur.peek().is_some_and(|next| next.is_ascii_digit()) => self.number(),
            '.' => self.prev = Prev::Dot,
            '+' | '-' => self.plus_minus(c),
            '\\' => return Flow::Done(Scanned::Unsure),
            c if c.is_ascii_digit() => self.number(),
            c if is_ident_start(c) => self.word(c),
            _ => self.prev = Prev::Operator,
        }
        Flow::Go
    }

    /// `++` and `--` after an operand are postfix and leave it an operand; every other `+` and `-` is an operator.
    fn plus_minus(&mut self, c: char) {
        if self.cur.peek() == Some(c) {
            self.cur.bump();
            if self.prev != Prev::Operand {
                self.prev = Prev::Operator;
            }
        } else {
            self.prev = Prev::Operator;
        }
    }

    fn number(&mut self) {
        self.cur.take_while(|c| is_ident_char(c) || c == '.');
        self.prev = Prev::Operand;
    }

    /// A word: a keyword that takes an operand, a statement head, or an identifier.
    fn word(&mut self, first: char) {
        let rest = self.cur.take_while(is_ident_char);
        let after_dot = self.prev == Prev::Dot;
        let mut word = String::with_capacity(rest.len() + first.len_utf8());
        word.push(first);
        word.push_str(rest);
        let word = word.as_str();
        self.prev = if !after_dot && BEFORE_OPERAND.contains(&word) {
            Prev::Operator
        } else {
            Prev::Operand
        };
        self.head = !after_dot && HEAD.contains(&word);
    }

    /// A `/`: a comment, a division or a regular expression.
    fn slash(&mut self) -> Flow {
        let line = self.cur.line();
        if self.cur.eat('/') {
            self.cur.skip_line();
            return Flow::Go;
        }
        if self.cur.eat('*') {
            if self.cur.skip_through("*/") {
                return Flow::Go;
            }
            return self.end(Scanned::one(Problem::Open {
                region: Region::BlockComment,
                line,
                until: Until::EndOfFile,
            }));
        }
        match self.prev {
            Prev::Operand => {
                // `a />` is a JSX element's end.
                if self.cur.peek() == Some('>') {
                    return Flow::Done(Scanned::Unsure);
                }
                self.cur.eat('=');
                self.prev = Prev::Operator;
                Flow::Go
            }
            Prev::BraceEnd | Prev::Dot => Flow::Done(Scanned::Unsure),
            Prev::Start | Prev::Operator => self.regex(),
        }
    }

    /// The rest of a regular expression literal, which has no brackets of its own as far as the scan is concerned.
    fn regex(&mut self) -> Flow {
        let mut in_class = false;
        loop {
            match self.cur.bump() {
                None | Some('\n') => return Flow::Done(Scanned::Unsure),
                Some('\\') => match self.cur.bump() {
                    None | Some('\n') => return Flow::Done(Scanned::Unsure),
                    Some(_) => {}
                },
                Some('[') => in_class = true,
                Some(']') => in_class = false,
                Some('/') if !in_class => break,
                Some(_) => {}
            }
        }
        self.cur.take_while(|c| c.is_ascii_alphabetic());
        self.prev = Prev::Operand;
        Flow::Go
    }

    /// A string in `quote`, which ends on its line unless a backslash carries it over.
    fn quoted(&mut self, quote: char) -> Flow {
        let line = self.cur.line();
        let from = self.cur.rest();
        loop {
            match self.cur.bump() {
                None => {
                    return self.end(Scanned::one(Problem::Open {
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
                    // An apostrophe in the text of an element (`<p>Don't</p>`) opens no string: a tag in what the
                    // "string" holds says the file is not plain JavaScript.
                    let used = from.len() - self.cur.rest().len();
                    let body = from.get(..used).unwrap_or("");
                    if body.contains("</") || body.contains("/>") {
                        return Flow::Done(Scanned::Unsure);
                    }
                    self.first.note(Problem::Open {
                        region: Region::String,
                        line,
                        until: Until::EndOfLine,
                    });
                    break;
                }
                Some(c) if c == quote => break,
                Some(_) => {}
            }
        }
        self.prev = Prev::Operand;
        Flow::Go
    }

    /// A closing bracket. A closer that does not fit is noted and the scan goes on, with the bracket it met popped.
    fn close(&mut self, closer: char) -> Flow {
        let line = self.cur.line();
        let slot = self.stack.last().copied();
        match slot {
            Some(Slot::Bracket { open, head }) => {
                self.stack.pop();
                if closer_of(open.ch) != closer {
                    self.first.note(Problem::Mismatch {
                        closer,
                        line,
                        opener: open.ch,
                        opened: open.line,
                    });
                }
                self.prev = match closer {
                    ')' if head => Prev::Operator,
                    ')' | ']' => Prev::Operand,
                    _ => Prev::BraceEnd,
                };
                Flow::Go
            }
            Some(Slot::Interp { line: opened }) => {
                self.stack.pop();
                if closer != '}' {
                    self.first.note(Problem::Mismatch {
                        closer,
                        line,
                        opener: '{',
                        opened,
                    });
                }
                Flow::Go
            }
            // A template's body is read by `template`, never here: the lexer cannot say more than that it is unsure.
            Some(Slot::Template { .. }) => Flow::Done(Scanned::Unsure),
            None => {
                self.first.note(Problem::Stray { closer, line });
                Flow::Go
            }
        }
    }

    /// The end of the text: every bracket and template that is still open, outermost first. The `${` of a template is
    /// left out, since the template is itself open.
    fn finish(&self) -> Scanned {
        let problems: Vec<Problem> = self
            .stack
            .iter()
            .filter_map(|slot| match *slot {
                Slot::Bracket { open, .. } => Some(Problem::Unclosed {
                    opener: open.ch,
                    line: open.line,
                }),
                Slot::Template { line } => Some(Problem::Open {
                    region: Region::Template,
                    line,
                    until: Until::EndOfFile,
                }),
                Slot::Interp { .. } => None,
            })
            .collect();
        if problems.is_empty() {
            Scanned::Clean
        } else {
            Scanned::Found(problems)
        }
    }
}
