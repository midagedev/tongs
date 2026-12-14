use super::{Cursor, Problem, Scanned, css, js};
use crate::tools::check::finding::{Region, Until};

const RAW_TEXT: &[&str] = &["textarea", "title", "xmp", "noembed", "noframes", "iframe"];

const JS_TYPES: &[&str] = &[
    "",
    "module",
    "text/javascript",
    "application/javascript",
    "text/ecmascript",
    "application/ecmascript",
    "application/x-javascript",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Script {
    pub(crate) module: bool,
    pub(crate) first_line: usize,
    pub(crate) text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inner {
    Scan,
    Skip,
}

struct Walk {
    inner: Inner,
    problems: Vec<Problem>,
    unsure: bool,
    scripts: Vec<Script>,
}

impl Walk {
    fn into_scanned(self) -> Scanned {
        if !self.problems.is_empty() {
            Scanned::Found(self.problems)
        } else if self.unsure {
            Scanned::Unsure
        } else {
            Scanned::Clean
        }
    }
}

fn walk(text: &str, inner: Inner) -> Walk {
    let lower = text.to_ascii_lowercase();
    let mut cur = Cursor::new(text);
    let mut walk = Walk {
        inner,
        problems: Vec::new(),
        unsure: false,
        scripts: Vec::new(),
    };
    loop {
        cur.take_while(|c| c != '<');
        if cur.bump().is_none() {
            return walk;
        }
        if markup(&mut cur, &lower, text, &mut walk) == Ended::Yes {
            return walk;
        }
    }
}

pub(super) fn scan(text: &str) -> Scanned {
    walk(text, Inner::Scan).into_scanned()
}

pub(crate) fn markup_only(text: &str) -> Scanned {
    walk(text, Inner::Skip).into_scanned()
}

pub(crate) fn scripts(text: &str) -> Vec<Script> {
    walk(text, Inner::Skip).scripts
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ended {
    Yes,
    No,
}

fn markup(cur: &mut Cursor<'_>, lower: &str, text: &str, walk: &mut Walk) -> Ended {
    let line = cur.line();
    if cur.eat_str("!--") {
        if cur.eat('>') || cur.eat_str("->") || cur.skip_through("-->") {
            return Ended::No;
        }
        return walk.ran_out(Region::HtmlComment, line);
    }
    match cur.peek() {
        Some('!' | '?' | '/') => {
            cur.skip_through(">");
            Ended::No
        }
        Some(c) if c.is_ascii_alphabetic() => start_tag(cur, lower, text, walk),
        _ => Ended::No,
    }
}

impl Walk {
    fn ran_out(&mut self, region: Region, line: usize) -> Ended {
        self.problems.push(Problem::Open {
            region,
            line,
            until: Until::EndOfFile,
        });
        Ended::Yes
    }
}

fn start_tag(cur: &mut Cursor<'_>, lower: &str, text: &str, walk: &mut Walk) -> Ended {
    let line = cur.line();
    let name = cur
        .take_while(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':')
        .to_ascii_lowercase();
    let before = cur.rest();
    loop {
        match cur.bump() {
            None => return walk.ran_out(Region::Tag, line),
            Some('>') => break,
            Some(quote @ ('"' | '\'')) => {
                if !cur.skip_through(&quote.to_string()) {
                    return walk.ran_out(Region::Tag, line);
                }
            }
            Some(_) => {}
        }
    }
    let used = before.len() - cur.rest().len();
    let attributes = before.get(..used.saturating_sub(1)).unwrap_or("");
    match name.as_str() {
        "script" => element(cur, lower, text, line, Body::Script(attributes), walk),
        "style" => element(cur, lower, text, line, Body::Style(attributes), walk),
        other if RAW_TEXT.contains(&other) => {
            let close = format!("</{other}");
            if let Some(found) = lower.get(cur.at..).and_then(|rest| rest.find(&close)) {
                cur.advance(found);
            } else {
                cur.advance(cur.rest().len());
            }
            Ended::No
        }
        _ => Ended::No,
    }
}

#[derive(Clone, Copy)]
enum Body<'a> {
    Script(&'a str),
    Style(&'a str),
}

fn script_kind(attributes: &str) -> Option<bool> {
    let kind = attribute(attributes, "type").unwrap_or_default();
    if attribute(attributes, "src").is_some() || !JS_TYPES.contains(&kind.as_str()) {
        return None;
    }
    Some(kind == "module")
}

fn element(
    cur: &mut Cursor<'_>,
    lower: &str,
    text: &str,
    opened: usize,
    body: Body<'_>,
    walk: &mut Walk,
) -> Ended {
    let (name, region) = match body {
        Body::Script(_) => ("script", Region::ScriptElement),
        Body::Style(_) => ("style", Region::StyleElement),
    };
    let start = cur.at;
    let first_line = cur.line();
    let close = format!("</{name}");
    let end = lower
        .get(start..)
        .and_then(|rest| rest.find(&close))
        .map(|found| start + found);
    let inner = text.get(start..end.unwrap_or(text.len())).unwrap_or("");
    let scanned = match body {
        Body::Script(attributes) => match script_kind(attributes) {
            Some(module) => {
                walk.scripts.push(Script {
                    module,
                    first_line,
                    text: inner.to_owned(),
                });
                match walk.inner {
                    Inner::Scan => js::scan(inner),
                    Inner::Skip => Scanned::Clean,
                }
            }
            None => Scanned::Clean,
        },
        Body::Style(attributes) => {
            let kind = attribute(attributes, "type").unwrap_or_default();
            if kind.is_empty() || kind == "text/css" {
                css::scan(inner)
            } else {
                Scanned::Clean
            }
        }
    };
    match scanned {
        Scanned::Found(problems) => walk.problems.extend(
            problems
                .into_iter()
                .map(|problem| problem.lowered(first_line - 1)),
        ),
        Scanned::Unsure => walk.unsure = true,
        Scanned::Clean => {}
    }
    match end {
        Some(found) => {
            cur.advance(found - start);
            cur.skip_through(">");
            Ended::No
        }
        None => walk.ran_out(region, opened),
    }
}

pub(in crate::tools::check) fn attribute(attributes: &str, wanted: &str) -> Option<String> {
    let mut cur = Cursor::new(attributes);
    loop {
        cur.take_while(|c| c.is_whitespace() || c == '/');
        let name = cur.take_while(|c| !c.is_whitespace() && c != '=' && c != '/');
        if name.is_empty() {
            return None;
        }
        cur.take_while(char::is_whitespace);
        let value = if cur.eat('=') {
            cur.take_while(char::is_whitespace);
            match cur.peek() {
                Some(quote @ ('"' | '\'')) => {
                    cur.bump();
                    let value = cur.take_while(|c| c != quote);
                    cur.bump();
                    value
                }
                _ => cur.take_while(|c| !c.is_whitespace()),
            }
        } else {
            ""
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value.trim().to_ascii_lowercase());
        }
    }
}
