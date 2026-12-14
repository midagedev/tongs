// PIN(2026-12-12): design values of the check's result: a message of a finding is cut at 100 bytes and its evidence at
// 80, so five findings stay inside the note's budget ([`super::note`]); chosen from the shape of the messages the
// built-in parsers print, not from a timing.
pub(crate) const MESSAGE_BYTES: usize = 100;
pub(crate) const EVIDENCE_BYTES: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Region {
    String,
    Template,
    RawString,
    TripleQuote,
    TextBlock,
    BlockComment,
    CommandSubstitution,
    ParameterExpansion,
    BackQuote,
    HtmlComment,
    ScriptElement,
    StyleElement,
    Tag,
}

impl Region {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Until {
    EndOfLine,
    EndOfFile,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    Unclosed {
        opener: char,
        line: usize,
    },
    Stray {
        closer: char,
        line: usize,
    },
    Mismatch {
        closer: char,
        line: usize,
        opener: char,
        opened: usize,
    },
    Open {
        region: Region,
        line: usize,
        until: Until,
    },
    Parser {
        line: Option<usize>,
        message: String,
    },
}

impl Problem {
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

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Unclosed(char),
    Stray(char),
    Mismatch { closer: char, opener: char },
    Region(Region, Until),
    Parser(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Finding {
    line: Option<usize>,
    key: Key,
    message: String,
    evidence: String,
}

impl Finding {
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

    pub(crate) const fn line(&self) -> Option<usize> {
        self.line
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn evidence(&self) -> &str {
        &self.evidence
    }

    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.key == other.key && self.evidence == other.evidence
    }
}

// PIN(2026-12-12): design value: a file keeps at most this many findings. A scan of a file made of nothing but openers
// would otherwise hold one finding per character; the note shows five, so the rest are counted, not kept.
pub(crate) const KEPT: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Findings {
    kept: Vec<Finding>,
    more: usize,
}

impl Findings {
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

    pub(crate) fn as_slice(&self) -> &[Finding] {
        &self.kept
    }

    pub(crate) fn len(&self) -> usize {
        self.kept.len() + self.more
    }
}

pub(crate) fn bounded(text: &str, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("").to_owned()
}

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
