//! HTML: comments, tags, and the bodies of `<script>` and `<style>` elements, which are scanned as the language they
//! hold. The markup itself is not checked for balance (HTML does not need its tags closed); what is reported is a
//! comment, a tag, a script or a style element that runs to the end of the file, and what the inner scan finds in a
//! script or style body, in the file's own lines.

use super::{Cursor, Problem, Scanned, css, js};
use crate::tools::check::finding::{Region, Until};

/// Elements whose content is text, not markup: a `<` inside is not a tag.
const RAW_TEXT: &[&str] = &["textarea", "title", "xmp", "noembed", "noframes", "iframe"];

/// The `type` values of a script the browser runs as JavaScript.
const JS_TYPES: &[&str] = &[
    "",
    "module",
    "text/javascript",
    "application/javascript",
    "text/ecmascript",
    "application/ecmascript",
    "application/x-javascript",
];

/// One script of a page that the browser runs as JavaScript: an inline body, not a `src`, not JSON or a template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Script {
    /// Whether it is an ES module (`type="module"`), which may use `import`, `export` and top-level `await`.
    pub(crate) module: bool,
    /// The line of the page the body starts on.
    pub(crate) first_line: usize,
    /// The body, from just after the start tag to the end tag.
    pub(crate) text: String,
}

/// Whether the walk reads the bodies of script elements.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Inner {
    /// Each body is scanned as the language it holds.
    Scan,
    /// Bodies are left to another reader: only the markup, the style bodies and the elements' own ends are checked.
    Skip,
}

/// What the walk found so far.
struct Walk {
    inner: Inner,
    problems: Vec<Problem>,
    unsure: bool,
    scripts: Vec<Script>,
}

impl Walk {
    /// What the walk came to.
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

/// Walks an HTML document.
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

/// Scans an HTML document, its script bodies as JavaScript.
pub(super) fn scan(text: &str) -> Scanned {
    walk(text, Inner::Scan).into_scanned()
}

/// Scans the markup of an HTML document and its style bodies, and leaves the script bodies to a reader that parses them.
pub(crate) fn markup_only(text: &str) -> Scanned {
    walk(text, Inner::Skip).into_scanned()
}

/// The scripts of an HTML document, in order.
pub(crate) fn scripts(text: &str) -> Vec<Script> {
    walk(text, Inner::Skip).scripts
}

/// Whether the walk is over.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ended {
    Yes,
    No,
}

/// What follows a `<`. A comment, a tag or a script that runs to the end of the text is noted and ends the walk.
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
    /// Notes that `region`, opened on `line`, runs to the end of the text; the walk is over.
    fn ran_out(&mut self, region: Region, line: usize) -> Ended {
        self.problems.push(Problem::Open {
            region,
            line,
            until: Until::EndOfFile,
        });
        Ended::Yes
    }
}

/// A start tag after its `<`: its name, its attributes up to the `>`, and then what its element holds.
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
    // The text between the name and the `>`, the `>` left out.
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

/// Which element's body is being read, with the attributes of its start tag.
#[derive(Clone, Copy)]
enum Body<'a> {
    Script(&'a str),
    Style(&'a str),
}

/// What a script element's start tag says its body is: JavaScript (a classic script or a module), or something the
/// scan does not read (JSON, a template, a `src`).
fn script_kind(attributes: &str) -> Option<bool> {
    let kind = attribute(attributes, "type").unwrap_or_default();
    if attribute(attributes, "src").is_some() || !JS_TYPES.contains(&kind.as_str()) {
        return None;
    }
    Some(kind == "module")
}

/// The body of a `<script>` or `<style>` element after its start tag, up to its end tag.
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

/// The value of attribute `wanted` in the text between a tag's name and its `>`, lowercased; `None` when it has none.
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
