use super::{Cursor, Problem, Scanned, is_ident_char};
use crate::tools::check::finding::{Region, Until};

#[derive(Clone, Copy, Debug)]
enum Frame {
    Dq { line: usize },
    Cmd { line: usize, parens: u32 },
    Param { line: usize, braces: u32 },
    Bq { line: usize },
}

impl Frame {
    const fn region(self) -> (Region, usize) {
        match self {
            Self::Dq { line } => (Region::String, line),
            Self::Cmd { line, .. } => (Region::CommandSubstitution, line),
            Self::Param { line, .. } => (Region::ParameterExpansion, line),
            Self::Bq { line } => (Region::BackQuote, line),
        }
    }
}

pub(super) fn scan(text: &str) -> Scanned {
    let mut cur = Cursor::new(text);
    let mut stack: Vec<Frame> = Vec::new();
    while let Some(c) = cur.bump() {
        let step = match stack.last().copied() {
            Some(Frame::Dq { .. }) => in_string(&mut cur, &mut stack, c),
            top => in_code(&mut cur, &mut stack, top, c),
        };
        if let Some(done) = step {
            return done;
        }
    }
    match stack.first().copied() {
        None => Scanned::Clean,
        Some(frame) => {
            let (region, line) = frame.region();
            Scanned::one(Problem::Open {
                region,
                line,
                until: Until::EndOfFile,
            })
        }
    }
}

fn in_string(cur: &mut Cursor<'_>, stack: &mut Vec<Frame>, c: char) -> Option<Scanned> {
    match c {
        '\\' => {
            cur.bump();
        }
        '"' => {
            stack.pop();
        }
        '$' => expansion(cur, stack),
        '`' => stack.push(Frame::Bq { line: cur.line() }),
        _ => {}
    }
    None
}

fn in_code(
    cur: &mut Cursor<'_>,
    stack: &mut Vec<Frame>,
    top: Option<Frame>,
    c: char,
) -> Option<Scanned> {
    match c {
        '\\' => {
            cur.bump();
        }
        '\'' => {
            let line = cur.line();
            if !cur.skip_through("'") {
                return Some(Scanned::one(Problem::Open {
                    region: Region::String,
                    line,
                    until: Until::EndOfFile,
                }));
            }
        }
        '"' => stack.push(Frame::Dq { line: cur.line() }),
        '`' => {
            if let Some(Frame::Bq { .. }) = top {
                stack.pop();
            } else {
                stack.push(Frame::Bq { line: cur.line() });
            }
        }
        '$' => expansion(cur, stack),
        '#' if starts_word(cur) && !matches!(top, Some(Frame::Param { .. })) => cur.skip_line(),
        '<' if cur.peek() == Some('<') => {
            cur.bump();
            if cur.peek() != Some('<') {
                return Some(Scanned::Unsure);
            }
        }
        '(' => {
            if let Some(Frame::Cmd { line, parens }) = top {
                replace_top(
                    stack,
                    Frame::Cmd {
                        line,
                        parens: parens + 1,
                    },
                );
            }
        }
        ')' => {
            if let Some(Frame::Cmd { line, parens }) = top {
                if parens == 0 {
                    stack.pop();
                } else {
                    replace_top(
                        stack,
                        Frame::Cmd {
                            line,
                            parens: parens - 1,
                        },
                    );
                }
            }
        }
        '{' => {
            if let Some(Frame::Param { line, braces }) = top {
                replace_top(
                    stack,
                    Frame::Param {
                        line,
                        braces: braces + 1,
                    },
                );
            }
        }
        '}' => {
            if let Some(Frame::Param { line, braces }) = top {
                if braces == 0 {
                    stack.pop();
                } else {
                    replace_top(
                        stack,
                        Frame::Param {
                            line,
                            braces: braces - 1,
                        },
                    );
                }
            }
        }
        c if matches!(top, Some(Frame::Cmd { .. })) && c == 'c' && starts_word(cur) => {
            let mut word = String::from(c);
            word.push_str(cur.take_while(is_ident_char));
            if word == "case" {
                return Some(Scanned::Unsure);
            }
        }
        _ => {}
    }
    None
}

fn expansion(cur: &mut Cursor<'_>, stack: &mut Vec<Frame>) {
    let line = cur.line();
    match cur.peek() {
        Some('(') => {
            cur.bump();
            stack.push(Frame::Cmd { line, parens: 0 });
        }
        Some('{') => {
            cur.bump();
            stack.push(Frame::Param { line, braces: 0 });
        }
        Some('\'') => {
            cur.bump();
            while let Some(c) = cur.bump() {
                match c {
                    '\\' => {
                        cur.bump();
                    }
                    '\'' => return,
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn replace_top(stack: &mut [Frame], frame: Frame) {
    if let Some(top) = stack.last_mut() {
        *top = frame;
    }
}

fn starts_word(cur: &Cursor<'_>) -> bool {
    cur.text_before_last()
        .chars()
        .next_back()
        .is_none_or(|before| before.is_whitespace() || ";|&<>()".contains(before))
}
