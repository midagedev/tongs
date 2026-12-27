use std::fmt;

use super::name::ToolName;
use super::plan::{Effect, Plan, Runs};
use crate::mcp::{PREFIX as MCP_PREFIX, ServerName, hidden, is_mcp_tool};
use crate::text::cut_chars;
use crate::workfolder::WorkPath;

pub const BUILTIN: [&str; 6] = ["read", "list", "grep", "write", "edit", "shell"];

// PIN(2026-12-16): the tools that left the tool list; a rule that names one is told so, and a hook matcher that names
// one still loads and matches no call.
const GONE: [&str; 2] = ["move", "page"];

pub const HOOK_TOOLS: [&str; 13] = [
    "read", "list", "grep", "write", "edit", "move", "shell", "page", "remember", "forget", "todo",
    "tell", "skill",
];

// PIN(2026-12-11): a rule is a name or a short command pattern; 200 holds any sensible one and bounds what the config
// error, the refusal and the journal repeat.
pub const RULE_MAX_CHARS: usize = 200;

// PIN(2026-12-11): one line of an error; the rest is cut with an ellipsis.
const SHOWN_CHARS: usize = 60;

const OPERATORS: [char; 10] = [';', '&', '|', '<', '>', '`', '$', '(', ')', '\\'];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sense {
    Allow,
    Deny,
}

impl Sense {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    Tool(ToolName),
    Server(ServerName),
    Shell(Pattern),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pattern {
    words: Vec<String>,
    open: bool,
}

impl Pattern {
    fn fits(&self, command: &[&str]) -> bool {
        if self.open {
            command.len() >= self.words.len()
                && self
                    .words
                    .iter()
                    .zip(command)
                    .all(|(word, got)| word == got)
        } else {
            command.len() == self.words.len()
                && self
                    .words
                    .iter()
                    .zip(command)
                    .all(|(word, got)| word == got)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject<'a> {
    Tool(&'a ToolName),
    Server(&'a ServerName),
    Command,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    source: String,
    sense: Sense,
    shape: Shape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Fault {
    Empty,
    TooLong { chars: usize },
    Padded,
    UnknownTool { known: String },
    GoneTool { tool: String },
    ShellNeedsPattern,
    PatternOnOtherTool { tool: String },
    BadMcpName,
    UnclosedPattern,
    TextAfterPattern,
    EmptyPattern,
    BadWord,
    StarNotLast,
    OperatorInPattern,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleError {
    fault: Fault,
    shown: String,
    column: usize,
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: rule {} column {}: {} — {}",
            self.name(),
            self.shown,
            self.column,
            self.what(),
            self.next()
        )
    }
}

impl std::error::Error for RuleError {}

impl RuleError {
    fn new(fault: Fault, text: &str, at: usize) -> Self {
        Self {
            fault,
            shown: shown(text),
            column: at.saturating_add(1),
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self.fault {
            Fault::Empty => "rule_empty",
            Fault::TooLong { .. } => "rule_too_long",
            Fault::Padded => "rule_padded",
            Fault::UnknownTool { .. } => "rule_unknown_tool",
            Fault::GoneTool { .. } => "rule_gone_tool",
            Fault::ShellNeedsPattern => "rule_shell_needs_pattern",
            Fault::PatternOnOtherTool { .. } => "rule_pattern_on_other_tool",
            Fault::BadMcpName => "rule_bad_mcp_name",
            Fault::UnclosedPattern => "rule_unclosed_pattern",
            Fault::TextAfterPattern => "rule_text_after_pattern",
            Fault::EmptyPattern => "rule_empty_pattern",
            Fault::BadWord => "rule_bad_word",
            Fault::StarNotLast => "rule_star_not_last",
            Fault::OperatorInPattern => "rule_operator_in_pattern",
        }
    }

    #[must_use]
    pub const fn column(&self) -> usize {
        self.column
    }

    #[must_use]
    pub fn shown(&self) -> &str {
        &self.shown
    }

    fn what(&self) -> String {
        match &self.fault {
            Fault::Empty => "the rule is empty".to_owned(),
            Fault::TooLong { chars } => {
                format!("the rule has {chars} characters and the limit is {RULE_MAX_CHARS}")
            }
            Fault::Padded => "the rule starts or ends with a space".to_owned(),
            Fault::UnknownTool { .. } => "this is not the name of a tool".to_owned(),
            Fault::GoneTool { tool } => format!("{tool} is no longer a tool"),
            Fault::ShellNeedsPattern => {
                "an allow rule for shell needs a command pattern, since it would allow every command"
                    .to_owned()
            }
            Fault::PatternOnOtherTool { tool } => {
                format!("only shell takes a command pattern, not {tool}")
            }
            Fault::BadMcpName => {
                "this is not an MCP tool name or a server wildcard (mcp__server__tool, mcp__server__*)"
                    .to_owned()
            }
            Fault::UnclosedPattern => "the pattern does not end with )".to_owned(),
            Fault::TextAfterPattern => "there is text after the closing )".to_owned(),
            Fault::EmptyPattern => "the pattern is empty".to_owned(),
            Fault::BadWord => {
                "words are separated by one space, with none empty".to_owned()
            }
            Fault::StarNotLast => "* may only be the last word of the pattern".to_owned(),
            Fault::OperatorInPattern => {
                "a pattern holds one command's words, with no ; & | < > ` $ ( ) or backslash"
                    .to_owned()
            }
        }
    }

    fn next(&self) -> String {
        match &self.fault {
            Fault::Empty | Fault::Padded | Fault::TooLong { .. } => {
                "write the rule as one name or pattern".to_owned()
            }
            Fault::UnknownTool { known } => {
                format!("use one of {known}, or an mcp__ name")
            }
            Fault::GoneTool { .. } => {
                "remove the rule: the model does this through shell now, and a shell rule covers it"
                    .to_owned()
            }
            Fault::ShellNeedsPattern => {
                "write shell(program arg *), or shell(*) to allow every command".to_owned()
            }
            Fault::PatternOnOtherTool { .. } => "drop the parentheses".to_owned(),
            Fault::BadMcpName => {
                "write mcp__server__tool, or mcp__server__* for every tool of a server".to_owned()
            }
            Fault::UnclosedPattern | Fault::TextAfterPattern => {
                "write shell(words), ending with )".to_owned()
            }
            Fault::EmptyPattern => "write the command's words, or * for any command".to_owned(),
            Fault::BadWord | Fault::StarNotLast | Fault::OperatorInPattern => {
                "write literal words, with at most a final * for anything after them".to_owned()
            }
        }
    }
}

fn shown(text: &str) -> String {
    cut_chars(&format!("{text:?}"), SHOWN_CHARS)
}

fn first_bad_char(text: &str) -> usize {
    text.chars()
        .enumerate()
        .find(|(at, c)| !(c.is_ascii_lowercase() || (*at > 0 && (c.is_ascii_digit() || *c == '_'))))
        .map_or(0, |(at, _)| at)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MatcherShape {
    Any,
    Rule(Shape),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolMatcher {
    source: String,
    shape: MatcherShape,
}

impl ToolMatcher {
    #[must_use]
    pub fn any() -> Self {
        Self {
            source: "*".to_owned(),
            shape: MatcherShape::Any,
        }
    }

    pub fn parse(text: &str, known: &[&str]) -> Result<Self, RuleError> {
        check_rule_text(text)?;
        let shape = if text == "*" {
            MatcherShape::Any
        } else {
            MatcherShape::Rule(parse_shape(text, true, known)?)
        };
        Ok(Self {
            source: text.to_owned(),
            shape,
        })
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub fn matches(&self, plan: &Plan) -> bool {
        match &self.shape {
            MatcherShape::Any => true,
            MatcherShape::Rule(shape) => shape_matches(shape, Sense::Deny, plan),
        }
    }
}

impl fmt::Display for ToolMatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.source)
    }
}

fn check_rule_text(text: &str) -> Result<(), RuleError> {
    let fail = |fault, at| RuleError::new(fault, text, at);
    let chars = text.chars().count();
    if chars == 0 {
        return Err(fail(Fault::Empty, 0));
    }
    if chars > RULE_MAX_CHARS {
        return Err(fail(Fault::TooLong { chars }, RULE_MAX_CHARS));
    }
    if text.starts_with(' ') {
        return Err(fail(Fault::Padded, 0));
    }
    if text.ends_with(' ') {
        return Err(fail(Fault::Padded, chars - 1));
    }
    Ok(())
}

fn parse_shape(text: &str, allow_bare_shell: bool, known: &[&str]) -> Result<Shape, RuleError> {
    let unknown = || Fault::UnknownTool {
        known: known.join(", "),
    };
    let fail = |fault, at| RuleError::new(fault, text, at);
    match text.split_once('(') {
        Some((tool, rest)) => Rule::shell_pattern(text, tool, rest, known),
        None if text == "shell" && !allow_bare_shell => Err(fail(Fault::ShellNeedsPattern, 0)),
        None if known.contains(&text) => Ok(Shape::Tool(
            ToolName::new(text).map_err(|_| fail(unknown(), 0))?,
        )),
        None if is_mcp_tool(text) => Rule::mcp(text),
        None if GONE.contains(&text) => Err(fail(
            Fault::GoneTool {
                tool: text.to_owned(),
            },
            0,
        )),
        None => Err(fail(unknown(), 0)),
    }
}

fn shape_matches(shape: &Shape, sense: Sense, plan: &Plan) -> bool {
    match shape {
        Shape::Tool(name) => {
            // WHY: a rule that names a file tool speaks of the work folder, so it does not grant a file outside it.
            plan.tool() == name
                && (sense == Sense::Deny
                    || (read_outside(plan).is_none() && !writes_shared_temp(plan)))
        }
        Shape::Server(server) => plan
            .effects()
            .iter()
            .any(|effect| matches!(effect, Effect::Mcp { server: got, .. } if got == server)),
        Shape::Shell(pattern) => {
            plan.tool().as_str() == "shell" && admits_commands(sense, pattern, plan.effects())
        }
    }
}

fn writes_shared_temp(plan: &Plan) -> bool {
    plan.effects()
        .iter()
        .any(|effect| matches!(effect, Effect::Write(path) if path.is_shared_temp()))
}

fn read_outside(plan: &Plan) -> Option<&WorkPath> {
    plan.effects().iter().find_map(|effect| match effect {
        Effect::ReadOutside(path) => Some(path),
        Effect::Read(_)
        | Effect::Write(_)
        | Effect::Network { .. }
        | Effect::Process { .. }
        | Effect::Host { .. }
        | Effect::Mcp { .. }
        | Effect::Memory { .. }
        | Effect::Skill { .. } => None,
    })
}

fn admits_commands(sense: Sense, pattern: &Pattern, effects: &[Effect]) -> bool {
    // WHY: a job kept past tongs's exit is out of its reach for good, so a rule written for a command does not grant it.
    let kept = effects.iter().any(|effect| {
        matches!(
            effect,
            Effect::Process {
                runs: Runs::Kept,
                ..
            }
        )
    });
    let commands: Vec<&str> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Process { command, .. } => Some(command.as_str()),
            Effect::Read(_)
            | Effect::ReadOutside(_)
            | Effect::Write(_)
            | Effect::Network { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => None,
        })
        .collect();
    match sense {
        Sense::Allow => {
            !commands.is_empty()
                && !kept
                && commands
                    .iter()
                    .all(|command| Rule::allowed_command(pattern, command))
        }
        Sense::Deny => commands
            .iter()
            .any(|command| Rule::denied_command(pattern, command)),
    }
}

impl Rule {
    pub fn allow(text: &str, known: &[&str]) -> Result<Self, RuleError> {
        Self::parse(text, Sense::Allow, known)
    }

    pub fn deny(text: &str, known: &[&str]) -> Result<Self, RuleError> {
        Self::parse(text, Sense::Deny, known)
    }

    fn parse(text: &str, sense: Sense, known: &[&str]) -> Result<Self, RuleError> {
        check_rule_text(text)?;
        let shape = parse_shape(text, sense == Sense::Deny, known)?;
        Ok(Self {
            source: text.to_owned(),
            sense,
            shape,
        })
    }

    fn mcp(text: &str) -> Result<Shape, RuleError> {
        let fail = |at| RuleError::new(Fault::BadMcpName, text, at);
        if let Some(server) = text
            .strip_prefix(MCP_PREFIX)
            .and_then(|rest| rest.strip_suffix("__*"))
        {
            return ServerName::new(server)
                .map(Shape::Server)
                .map_err(|_| fail(MCP_PREFIX.len() + first_bad_char(server)));
        }
        ToolName::new(text)
            .map(Shape::Tool)
            .map_err(|_| fail(first_bad_char(text)))
    }

    fn shell_pattern(
        text: &str,
        tool: &str,
        rest: &str,
        known: &[&str],
    ) -> Result<Shape, RuleError> {
        let fail = |fault, at| RuleError::new(fault, text, at);
        let open_at = tool.chars().count();
        if tool != "shell" {
            return Err(if known.contains(&tool) {
                fail(
                    Fault::PatternOnOtherTool {
                        tool: tool.to_owned(),
                    },
                    open_at,
                )
            } else {
                fail(
                    Fault::UnknownTool {
                        known: known.join(", "),
                    },
                    0,
                )
            });
        }
        let Some(body) = rest.strip_suffix(')') else {
            let at = text.chars().count().saturating_sub(1);
            return Err(fail(Fault::UnclosedPattern, at));
        };
        let body_at = open_at + 1;
        if let Some((before, _)) = body.split_once(')') {
            return Err(fail(
                Fault::TextAfterPattern,
                body_at + before.chars().count(),
            ));
        }
        if body.is_empty() {
            return Err(fail(Fault::EmptyPattern, body_at));
        }
        if let Some(at) = body
            .chars()
            .position(|c| OPERATORS.contains(&c) || c.is_control())
        {
            return Err(fail(Fault::OperatorInPattern, body_at + at));
        }
        let mut words = Vec::new();
        let mut star_at = None;
        let mut at = body_at;
        for word in body.split(' ') {
            if word.is_empty() {
                return Err(fail(Fault::BadWord, at));
            }
            if let Some(star) = star_at {
                return Err(fail(Fault::StarNotLast, star));
            }
            if word == "*" {
                star_at = Some(at);
            } else if word.contains('*') {
                let star = word.chars().position(|c| c == '*').unwrap_or(0);
                return Err(fail(Fault::StarNotLast, at + star));
            } else {
                words.push(word.to_owned());
            }
            at += word.chars().count() + 1;
        }
        Ok(Shape::Shell(Pattern {
            words,
            open: star_at.is_some(),
        }))
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub fn shown(&self) -> String {
        shown(&self.source)
    }

    #[must_use]
    pub const fn subject(&self) -> Subject<'_> {
        match &self.shape {
            Shape::Tool(name) => Subject::Tool(name),
            Shape::Server(server) => Subject::Server(server),
            Shape::Shell(_) => Subject::Command,
        }
    }

    #[must_use]
    pub const fn sense(&self) -> Sense {
        self.sense
    }

    #[must_use]
    pub fn matches(&self, plan: &Plan) -> bool {
        shape_matches(&self.shape, self.sense, plan)
    }

    fn denies_command(&self, command: &str) -> bool {
        match &self.shape {
            Shape::Tool(name) => name.as_str() == "shell",
            Shape::Shell(pattern) => Self::denied_command(pattern, command),
            Shape::Server(_) => false,
        }
    }

    fn allowed_command(pattern: &Pattern, command: &str) -> bool {
        !has_operator(command) && pattern.fits(&words_of(command))
    }

    fn denied_command(pattern: &Pattern, command: &str) -> bool {
        let fits = |text: &str| {
            text.split(|c: char| OPERATORS.contains(&c) || c.is_control())
                .any(|part| pattern.fits(&denied_words(part)))
        };
        fits(command) || fits(&command.replace('\\', ""))
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.source)
    }
}

fn has_operator(command: &str) -> bool {
    command.chars().any(|c| {
        OPERATORS.contains(&c) || c.is_control() || (c != ' ' && c.is_whitespace()) || hidden(c)
    })
}

fn words_of(command: &str) -> Vec<&str> {
    command.split(' ').filter(|word| !word.is_empty()).collect()
}

fn denied_words(part: &str) -> Vec<&str> {
    part.split_whitespace().collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadRule {
    pub sense: Sense,
    pub index: usize,
    pub error: RuleError,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    allow: Vec<Rule>,
    deny: Vec<Rule>,
}

impl Rules {
    #[must_use]
    pub const fn none() -> Self {
        Self {
            allow: Vec::new(),
            deny: Vec::new(),
        }
    }

    pub fn parse(allow: &[String], deny: &[String], known: &[&str]) -> Result<Self, BadRule> {
        let parse_all = |texts: &[String], sense| {
            texts
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    Rule::parse(text, sense, known).map_err(|error| BadRule {
                        sense,
                        index,
                        error,
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Self {
            allow: parse_all(allow, Sense::Allow)?,
            deny: parse_all(deny, Sense::Deny)?,
        })
    }

    #[must_use]
    pub fn of(&self, sense: Sense) -> &[Rule] {
        match sense {
            Sense::Allow => &self.allow,
            Sense::Deny => &self.deny,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.deny.is_empty()
    }

    #[must_use]
    pub fn joined(&self, other: &Self) -> Self {
        Self {
            allow: self.allow.iter().chain(&other.allow).cloned().collect(),
            deny: self.deny.iter().chain(&other.deny).cloned().collect(),
        }
    }

    #[must_use]
    pub fn denying(&self, plan: &Plan) -> Option<&Rule> {
        // WHY: a read outside the work folder may do what `cat` in the shell may, so a rule that denies that denies it.
        let as_commands = read_outside(plan)
            .map(|path| [path.requested(), path.shown()].map(|text| format!("cat {text}")));
        self.deny.iter().find(|rule| {
            rule.matches(plan)
                || as_commands
                    .iter()
                    .flatten()
                    .any(|command| rule.denies_command(command))
        })
    }

    #[must_use]
    pub fn allowing(&self, plan: &Plan) -> Option<&Rule> {
        self.allow.iter().find(|rule| rule.matches(plan))
    }
}

#[cfg(test)]
mod tests;
