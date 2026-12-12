//! What a check found in one file, and what two checks compare findings by.
//!
//! A scanner or a parser reports a [`Problem`]: a typed fact with the line it is on. [`Finding`] is a problem made
//! readable (a message and the line's text as evidence) and carries the key by which a later check tells it from a new
//! one: never the line number, which moves when text is inserted above it.

// PIN(2026-12-12): design values of the check's result: a message of a finding is cut at 100 bytes and its evidence at
// 80, so five findings stay inside the note's budget ([`super::note`]); chosen from the shape of the messages the
// built-in parsers print, not from a timing.
/// The most bytes of a finding's message.
pub(crate) const MESSAGE_BYTES: usize = 100;
/// The most bytes of a finding's evidence line.
pub(crate) const EVIDENCE_BYTES: usize = 80;

/// A stretch of text that opens and has to close.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Region {
    /// A quoted string.
    String,
    /// A template literal (JavaScript).
    Template,
    /// A raw string (Rust, C++).
    RawString,
    /// A triple-quoted string (Python).
    TripleQuote,
    /// A text block (Java).
    TextBlock,
    /// A block comment.
    BlockComment,
    /// `$(` in a shell script.
    CommandSubstitution,
    /// `${` in a shell script.
    ParameterExpansion,
    /// A backquoted command in a shell script.
    BackQuote,
    /// `<!--` in HTML.
    HtmlComment,
    /// A `<script>` element.
    ScriptElement,
    /// A `<style>` element.
    StyleElement,
    /// A tag, from `<` to `>`.
    Tag,
}

impl Region {
    /// How a message names it.
    const fn words(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Template => "template literal",
            Self::RawString => "raw string",
            Self::TripleQuote => "triple-quoted string",
            Self::TextBlock => "text block",
            Self::BlockComment => "block comment",
            Self::CommandSubstitution => "command substitution `$(`",
            Self::ParameterExpansion => "parameter expansion `${`",
            Self::BackQuote => "backquoted command",
            Self::HtmlComment => "comment `<!--`",
            Self::ScriptElement => "`<script>` element",
            Self::StyleElement => "`<style>` element",
            Self::Tag => "tag",
        }
    }
}

/// Where a region that did not close ran out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Until {
    /// At the end of its line, in a language whose strings cannot span lines.
    EndOfLine,
    /// At the end of the file: what a write that was cut off looks like.
    EndOfFile,
}

/// What a scanner or a parser found, with the line it is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    /// An opener the file never closes.
    Unclosed {
        /// The bracket.
        opener: char,
        /// Its line.
        line: usize,
    },
    /// A closer with nothing open.
    Stray {
        /// The bracket.
        closer: char,
        /// Its line.
        line: usize,
    },
    /// A closer that closes another kind of opener.
    Mismatch {
        /// The closing bracket.
        closer: char,
        /// Its line.
        line: usize,
        /// The bracket that is open.
        opener: char,
        /// The line it was opened on.
        opened: usize,
    },
    /// A region that does not close.
    Open {
        /// What opened.
        region: Region,
        /// The line it opened on.
        line: usize,
        /// Where it ran out.
        until: Until,
    },
    /// A parser's own verdict, in its words.
    Parser {
        /// The line, when the parser named one.
        line: Option<usize>,
        /// What it said.
        message: String,
    },
}

impl Problem {
    /// The same problem for text that starts `lines` lines further down: what a scan of a script body in an HTML file
    /// reports in the file's own lines.
    pub(crate) fn lowered(self, lines: usize) -> Self {
        match self {
            Self::Unclosed { opener, line } => Self::Unclosed {
                opener,
                line: line + lines,
            },
            Self::Stray { closer, line } => Self::Stray {
                closer,
                line: line + lines,
            },
            Self::Mismatch {
                closer,
                line,
                opener,
                opened,
            } => Self::Mismatch {
                closer,
                line: line + lines,
                opener,
                opened: opened + lines,
            },
            Self::Open {
                region,
                line,
                until,
            } => Self::Open {
                region,
                line: line + lines,
                until,
            },
            Self::Parser { line, message } => Self::Parser {
                line: line.map(|line| line + lines),
                message,
            },
        }
    }
}

/// What a finding is, apart from where: the first half of what two findings are compared by.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    /// An opener never closed.
    Unclosed(char),
    /// A closer with nothing open.
    Stray(char),
    /// A closer of another kind than the opener.
    Mismatch {
        /// The closing bracket.
        closer: char,
        /// The bracket that is open.
        opener: char,
    },
    /// A region that does not close.
    Region(Region, Until),
    /// A parser's message.
    Parser(String),
}

/// One thing a check found: where, what, and the line's own text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Finding {
    line: Option<usize>,
    key: Key,
    message: String,
    evidence: String,
}

impl Finding {
    /// The finding `problem` is, in the file whose lines are `lines`: the line's text becomes the evidence. A parser that
    /// named a line past the end of the text, or a blank one (a file cut after a newline), is placed on the last line
    /// that has text.
    pub(crate) fn of(problem: Problem, lines: &[&str]) -> Self {
        let (line, key, message) = match problem {
            Problem::Unclosed { opener, line } => (
                Some(line),
                Key::Unclosed(opener),
                format!("`{opener}` opened here is never closed"),
            ),
            Problem::Stray { closer, line } => (
                Some(line),
                Key::Stray(closer),
                format!("`{closer}` closes nothing"),
            ),
            Problem::Mismatch {
                closer,
                line,
                opener,
                opened,
            } => (
                Some(line),
                Key::Mismatch { closer, opener },
                format!("`{closer}` does not match the `{opener}` opened on line {opened}"),
            ),
            Problem::Open {
                region,
                line,
                until,
            } => (
                Some(line),
                Key::Region(region, until),
                format!(
                    "{} opened here is not closed before the end of the {}",
                    region.words(),
                    match until {
                        Until::EndOfLine => "line",
                        Until::EndOfFile => "file",
                    }
                ),
            ),
            Problem::Parser { line, message } => (
                line,
                Key::Parser(message.clone()),
                bounded(message.trim(), MESSAGE_BYTES),
            ),
        };
        let (line, evidence) = match line.and_then(|line| nearest_line(lines, line)) {
            Some((line, shown)) => (Some(line), bounded(shown.trim(), EVIDENCE_BYTES)),
            None => (line, String::new()),
        };
        Self {
            line,
            key,
            message,
            evidence,
        }
    }

    /// The line, when there is one.
    pub(crate) const fn line(&self) -> Option<usize> {
        self.line
    }

    /// What was found, in words.
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    /// The text of the line it is on, cut to [`EVIDENCE_BYTES`].
    pub(crate) fn evidence(&self) -> &str {
        &self.evidence
    }

    /// Whether `other` is the same finding at another time: the same kind on a line with the same text. A line number is
    /// not part of it, so text inserted above does not make an old finding new.
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.key == other.key && self.evidence == other.evidence
    }
}

// PIN(2026-12-12): design value: a file keeps at most this many findings. A scan of a file made of nothing but openers
// would otherwise hold one finding per character; the note shows five, so the rest are counted, not kept.
/// The most findings a check keeps of one file.
pub(crate) const KEPT: usize = 64;

/// At least one finding, and how many more than were kept there are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Findings {
    kept: Vec<Finding>,
    more: usize,
}

impl Findings {
    /// The findings of `problems` in the file `text`, or `None` when there are none. At most [`KEPT`] are made into
    /// findings; the others are counted.
    pub(crate) fn of(problems: Vec<Problem>, text: &str) -> Option<Self> {
        if problems.is_empty() {
            return None;
        }
        let lines: Vec<&str> = text.lines().collect();
        let more = problems.len().saturating_sub(KEPT);
        let kept = problems
            .into_iter()
            .take(KEPT)
            .map(|problem| Finding::of(problem, &lines))
            .collect();
        Some(Self { kept, more })
    }

    /// The findings that were kept, in the order found.
    pub(crate) fn as_slice(&self) -> &[Finding] {
        &self.kept
    }

    /// How many findings there are in all, which is at least one.
    pub(crate) fn len(&self) -> usize {
        self.kept.len() + self.more
    }
}

/// `text` cut to at most `max` bytes at a character boundary.
pub(crate) fn bounded(text: &str, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("").to_owned()
}

/// The 1-based `line` of a file and its text; a line past the end or a blank one gives the last line at or before it that
/// has text. `None` for a file with no line that has any.
pub(crate) fn nearest_line<'a>(lines: &[&'a str], line: usize) -> Option<(usize, &'a str)> {
    let mut at = line.min(lines.len());
    while at > 0 {
        let shown = lines.get(at - 1).copied().unwrap_or("");
        if !shown.trim().is_empty() {
            return Some((at, shown));
        }
        at -= 1;
    }
    None
}
