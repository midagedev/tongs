use super::{Cursor, First, Opener, Problem, Scanned, closer_of, is_ident_char, is_ident_start};
use crate::tools::check::finding::{Region, Until};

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

const HEAD: &[&str] = &["if", "while", "for", "with"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prev {
    Start,
    Operand,
    Operator,
    BraceEnd,
    Dot,
}

#[derive(Clone, Copy, Debug)]
enum Slot {
    Bracket { open: Opener, head: bool },
    Template { line: usize },
    Interp { line: usize },
}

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

    fn end(&mut self, last: Scanned) -> Flow {
        Flow::Done(self.first.conclude(last))
    }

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
            Some(Slot::Template { .. }) => Flow::Done(Scanned::Unsure),
            None => {
                self.first.note(Problem::Stray { closer, line });
                Flow::Go
            }
        }
    }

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
