//! Allow and deny rules: what a person pins in the config so a call is let through or refused without asking
//! (design §7.3).
//!
//! A rule is text parsed into a type once, when the config loads; a bad rule is a [`RuleError`] with its text and the
//! column of the fault. The grammar is small on purpose, with no regex:
//!
//! - `read`, `write`, `edit`, `move`, `list`, `grep`, `shell`, or the name of a tool the host registered: a tool by
//!   name, one the host named as known when it parsed the rule (a typo is an error, not a rule that never matches);
//! - `mcp__server__tool`: one tool of an MCP server, by its registered name; `mcp__server__*`: every tool of that
//!   server;
//! - `shell(program)`, `shell(program arg)`: a command whose words are exactly these words;
//!   `shell(program arg *)`: a command that starts with these words (a literal prefix) and then has anything. The `*`
//!   is only ever the last word. `shell(*)` is any command.
//!
//! A rule matches text. It is not a sandbox: a command can say the same thing in other words (`env`, a script, a
//! different path), so a deny rule narrows what the model can do by accident, not what a command can reach.
//!
//! **A command with an operator never matches an allow rule.** `;`, `&`, `|`, `<`, `>`, a backtick, `$`, `(`, `)`, a
//! backslash, a line break or any control character anywhere in the command (a quoted one too) makes
//! [`Rule::matches`] say no for an allow rule, so the call asks. So does any Unicode whitespace but the ASCII space and
//! any character that is not what it looks like (a zero-width or bidirectional-control character): `sh` splits words at
//! the ASCII space alone, and an allow rule reads words the way `sh` does, so `git\u{a0}status` is one word, not two.
//! A deny rule reads the other way, over-approximating on purpose: it matches when any part of the command between
//! operators starts with the pattern, so `echo x; rm -rf build` is denied by `shell(rm *)`, words are split at any
//! Unicode whitespace, and a backslash inside a word is removable (`r\m x` is `rm x`).

use std::fmt;

use super::name::ToolName;
use super::plan::{Effect, Plan};
use crate::mcp::{PREFIX as MCP_PREFIX, ServerName, hidden, is_mcp_tool};

/// The built-in tools' names, in the order the toolbox registers them: the words a bare rule may use, with the names of
/// the host's own tools.
pub const BUILTIN: [&str; 8] = [
    "read", "list", "grep", "write", "edit", "move", "shell", "page",
];

/// Every built-in tool name a `pre_tool` or `post_tool` hook matcher may name directly, including the optional host
/// tools (`remember`, `forget`, `todo`, `tell`, `skill`).
pub const HOOK_TOOLS: [&str; 13] = [
    "read", "list", "grep", "write", "edit", "move", "shell", "page", "remember", "forget", "todo",
    "tell", "skill",
];

/// The most characters a rule's text has.
// PIN(2026-12-11): a rule is a name or a short command pattern; 200 holds any sensible one and bounds what the config
// error, the refusal and the journal repeat.
pub const RULE_MAX_CHARS: usize = 200;

/// How many characters of a rule an error shows.
// PIN(2026-12-11): one line of an error; the rest is cut with an ellipsis.
const SHOWN_CHARS: usize = 60;

/// The characters that make a command more than one program's words: a command containing one never matches an allow
/// rule, and splits the command for a deny rule.
const OPERATORS: [char; 10] = [';', '&', '|', '<', '>', '`', '$', '(', ')', '\\'];

/// Which way a rule reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sense {
    /// The call runs without asking.
    Allow,
    /// The call does not run.
    Deny,
}

impl Sense {
    /// The word a config file keys the list by: `allow` or `deny`.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

/// What a rule matches.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    /// A tool by its registered name.
    Tool(ToolName),
    /// Every tool of an MCP server.
    Server(ServerName),
    /// A `shell` call whose command fits the pattern.
    Shell(Pattern),
}

/// A command pattern: the words, and whether anything may follow them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pattern {
    words: Vec<String>,
    open: bool,
}

impl Pattern {
    /// Whether `command`'s words fit: equal to the pattern's words, or starting with them when the pattern is open.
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

/// What a rule is about, for a host that checks its rules against the tools it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject<'a> {
    /// A tool by its registered name: a built-in's, a host's or `mcp__server__tool`.
    Tool(&'a ToolName),
    /// Every tool of an MCP server (`mcp__server__*`).
    Server(&'a ServerName),
    /// The commands of the `shell` tool that fit a pattern: it matches whatever command the model writes.
    Command,
}

/// One parsed rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    source: String,
    sense: Sense,
    shape: Shape,
}

/// What is wrong with a rule's text.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Fault {
    Empty,
    TooLong { chars: usize },
    Padded,
    UnknownTool { known: String },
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

/// A rule's text that does not parse: the rule as written (cut and escaped for one line) and the column of the fault.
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

    /// The stable name, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self.fault {
            Fault::Empty => "rule_empty",
            Fault::TooLong { .. } => "rule_too_long",
            Fault::Padded => "rule_padded",
            Fault::UnknownTool { .. } => "rule_unknown_tool",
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

    /// The column, counting characters from 1, where the fault is.
    #[must_use]
    pub const fn column(&self) -> usize {
        self.column
    }

    /// The rule as written, escaped and cut for one line.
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

/// `text` escaped for one line and cut to [`SHOWN_CHARS`] characters.
fn shown(text: &str) -> String {
    let escaped = format!("{text:?}");
    if escaped.chars().count() <= SHOWN_CHARS {
        return escaped;
    }
    let mut cut: String = escaped.chars().take(SHOWN_CHARS).collect();
    cut.push('…');
    cut
}

/// The column of the first character of `text` that a tool name does not allow.
fn first_bad_char(text: &str) -> usize {
    text.chars()
        .enumerate()
        .find(|(at, c)| !(c.is_ascii_lowercase() || (*at > 0 && (c.is_ascii_digit() || *c == '_'))))
        .map_or(0, |(at, _)| at)
}

/// What a [`ToolMatcher`] matches: any tool (`*`), or one [`Shape`] from the permission-rule grammar.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MatcherShape {
    /// Any tool call (`*`).
    Any,
    /// One parsed permission-rule shape.
    Rule(Shape),
}

/// A tool matcher for `pre_tool` and `post_tool` hooks: the same grammar as [`Rule`] plus `*` for every tool,
/// parsed by the same parser (one grammar, not a copy).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolMatcher {
    source: String,
    shape: MatcherShape,
}

impl ToolMatcher {
    /// A matcher that matches every tool (`*`).
    #[must_use]
    pub fn any() -> Self {
        Self {
            source: "*".to_owned(),
            shape: MatcherShape::Any,
        }
    }

    /// Parses a tool matcher using the same grammar as [`Rule`], allowing `*` for any tool and bare `shell`.
    ///
    /// # Errors
    ///
    /// A [`RuleError`] naming the fault and its column.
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

    /// The matcher text as written.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Whether this matcher matches `plan`.
    ///
    /// For `shell(...)` patterns this uses the same over-approximating split as deny rules so a compound command such as
    /// `echo x; rm -rf build` still triggers a `shell(rm *)` hook.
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

/// Validates non-emptiness, length bound, and outer padding shared by [`Rule`] and [`ToolMatcher`].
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

/// Parses one [`Shape`] (tool name, `mcp__server__tool`, `mcp__server__*`, or `shell(words)`), shared by [`Rule`] and
/// [`ToolMatcher`].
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
        None => Err(fail(unknown(), 0)),
    }
}

/// Evaluates `shape` against `plan` under `sense` (strict for allow, over-approximating for deny and hook matchers).
fn shape_matches(shape: &Shape, sense: Sense, plan: &Plan) -> bool {
    match shape {
        Shape::Tool(name) => plan.tool() == name,
        Shape::Server(server) => plan
            .effects()
            .iter()
            .any(|effect| matches!(effect, Effect::Mcp { server: got, .. } if got == server)),
        Shape::Shell(pattern) => {
            plan.tool().as_str() == "shell" && admits_commands(sense, pattern, plan.effects())
        }
    }
}

/// Whether the commands `effects` start fit `pattern` under `sense`.
fn admits_commands(sense: Sense, pattern: &Pattern, effects: &[Effect]) -> bool {
    let commands: Vec<&str> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Process { command, .. } => Some(command.as_str()),
            Effect::Read(_)
            | Effect::Write(_)
            | Effect::Move { .. }
            | Effect::Network { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => None,
        })
        .collect();
    match sense {
        Sense::Allow => {
            !commands.is_empty()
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
    /// Parses an allow rule; a bare tool name must be one of `known`.
    ///
    /// # Errors
    ///
    /// A [`RuleError`] naming the fault and its column.
    pub fn allow(text: &str, known: &[&str]) -> Result<Self, RuleError> {
        Self::parse(text, Sense::Allow, known)
    }

    /// Parses a deny rule; a bare tool name must be one of `known`.
    ///
    /// # Errors
    ///
    /// A [`RuleError`] naming the fault and its column.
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

    /// `mcp__server__tool` or `mcp__server__*`.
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

    /// `shell(words)` where `tool` is the text before the `(` and `rest` the text after it.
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

    /// The rule's text as it was written.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The rule's text for a line a person reads: escaped (`{:?}`, so a control character is visible as an escape) and cut
    /// to `SHOWN_CHARS` characters with an ellipsis.
    #[must_use]
    pub fn shown(&self) -> String {
        shown(&self.source)
    }

    /// What the rule is about: a tool, a server's tools, or the commands of `shell`.
    #[must_use]
    pub const fn subject(&self) -> Subject<'_> {
        match &self.shape {
            Shape::Tool(name) => Subject::Tool(name),
            Shape::Server(server) => Subject::Server(server),
            Shape::Shell(_) => Subject::Command,
        }
    }

    /// Which way the rule reads.
    #[must_use]
    pub const fn sense(&self) -> Sense {
        self.sense
    }

    /// Whether the rule matches `plan`. An allow rule for a command needs the whole command to fit and to hold no
    /// operator; a deny rule for a command needs any part of the command between operators to fit.
    #[must_use]
    pub fn matches(&self, plan: &Plan) -> bool {
        shape_matches(&self.shape, self.sense, plan)
    }

    /// An allow rule's reading of one command, the way `sh` reads it: nothing in it but plain words (no operator, no
    /// control character, no whitespace but the ASCII space, no character that is not what it looks like), split at the
    /// ASCII space, and the words fit.
    fn allowed_command(pattern: &Pattern, command: &str) -> bool {
        !has_operator(command) && pattern.fits(&words_of(command))
    }

    /// A deny rule's reading of one command: any part between operators fits, read two ways. As written, a backslash
    /// is an operator that ends a part (`\rm x` has the part `rm x`). With every backslash removed, as `sh` removes one
    /// inside a word (`r\m x` runs `rm x`). Either reading denying is a denial; a deny rule over-approximates.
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

/// Whether `command` holds, anywhere and a quoted one too, what an allow rule does not read: an operator, a control
/// character (a tab and a line break among them), whitespace that is not the ASCII space (`sh` does not split words
/// there, so a rule must not either), or a character that is not what it looks like ([`hidden`]).
fn has_operator(command: &str) -> bool {
    command.chars().any(|c| {
        OPERATORS.contains(&c) || c.is_control() || (c != ' ' && c.is_whitespace()) || hidden(c)
    })
}

/// The words of `command` as `sh` splits them: at the ASCII space. [`has_operator`] has already turned away every
/// other blank, so what is left is runs of other characters.
fn words_of(command: &str) -> Vec<&str> {
    command.split(' ').filter(|word| !word.is_empty()).collect()
}

/// The words of one part of a command for a deny rule: split at any Unicode whitespace, which over-approximates `sh`'s
/// ASCII space, so `rm\u{a0}-rf` is read as `rm -rf`.
fn denied_words(part: &str) -> Vec<&str> {
    part.split_whitespace().collect()
}

/// The rule of a list that did not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadRule {
    /// Which list it is in.
    pub sense: Sense,
    /// Its place in that list, from 0.
    pub index: usize,
    /// What is wrong.
    pub error: RuleError,
}

/// The rules a session was given: the allow list and the deny list, each in the order written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    allow: Vec<Rule>,
    deny: Vec<Rule>,
}

impl Rules {
    /// No rules.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            allow: Vec::new(),
            deny: Vec::new(),
        }
    }

    /// The two lists, each of rules parsed with its own sense.
    ///
    /// # Errors
    ///
    /// A [`BadRule`] for the first rule in `allow`, then `deny`, that does not parse. A bare tool name must be one of
    /// `known`.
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

    /// The rules of `sense`, in the order written.
    #[must_use]
    pub fn of(&self, sense: Sense) -> &[Rule] {
        match sense {
            Sense::Allow => &self.allow,
            Sense::Deny => &self.deny,
        }
    }

    /// Whether there are no rules.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.deny.is_empty()
    }

    /// The first deny rule that matches `plan`.
    #[must_use]
    pub fn denying(&self, plan: &Plan) -> Option<&Rule> {
        self.deny.iter().find(|rule| rule.matches(plan))
    }

    /// The first allow rule that matches `plan`.
    #[must_use]
    pub fn allowing(&self, plan: &Plan) -> Option<&Rule> {
        self.allow.iter().find(|rule| rule.matches(plan))
    }
}

#[cfg(test)]
mod tests;
