//! Slash commands: the one place a command exists.
//!
//! [`classify_with`] reads the composer's text once and says what it is: a message for the model, a [`Command`] with its
//! typed argument, a word that names no command, or a command given an argument it does not take. Nothing else in the
//! crate looks at a `/`: the state matches on [`Line`], the hint row and Tab ask [`offer`] and [`completed`], `/help`
//! draws [`Name::ALL`], and `docs/chat.md` and `docs/commands.md` are checked against the same table by the tests here.
//!
//! # The line rule
//!
//! A line is a command line when all of these hold; otherwise it is a message, sent as typed.
//!
//! 1. The first character is `/` (nothing before it, not even a space).
//! 2. The text, with its trailing white space ignored, is one line. A draft of several lines is always a message,
//!    even when its first line is a command.
//! 3. The word after the `/`, up to the first white space, is ASCII letters and nothing else. A path (`/usr/bin`,
//!    `/etc/hosts`), a word with a digit, a dot or a dash (`/v2`, `/a.b`) and a `/` followed by a space (`/ is the
//!    root`) are messages. A `/` alone is a command line whose word is empty: it names no command, so it is refused as
//!    unknown and offers every command.
//!
//! A command line whose word is in the table is a [`Command`]; one whose word is not is [`Line::Unknown`], answered by
//! name and never sent (`/etc is wrong` is refused, and `//etc is wrong` sends `/etc is wrong`). Names are exact:
//! `/Help` is unknown, and the nearest name within two edits is offered.
//!
//! The escape is a second `/`: `//x` where `/x` would be a command line sends `/x` as a message, one slash dropped
//! (`//` alone sends a `/`).
//! A `//` text that is not that (`//usr/bin`, `// comment`) is already a message and is sent unchanged, so the escape
//! never alters a message that did not need it.
//!
//! The words after the name are the argument. A command that takes none and is given some, or one that takes one word
//! and is given more, is [`Line::Malformed`], answered by name and never half run.
//!
//! # The shell line rule
//!
//! A line whose first character is `!` (nothing before it, not even a space) is a shell line, never a message: what
//! follows runs as a command in the work folder, without the model and without an approval card, and is never sent to
//! the model as a prompt ([`Line::Shell`]).
//!
//! 1. The command is the text after the `!`, without the blanks around it (`!ls -la`, `! ls -la` and `!ls -la  ` run
//!    `ls -la`); a line break after the command, at the end of the text, is a blank like the others.
//! 2. A `!` with nothing but blanks after it names no command and is refused ([`ShellWhy::Empty`]).
//! 3. A draft of several lines that starts with `!` is refused ([`ShellWhy::ManyLines`]): a pasted block never runs as
//!    a command line by mistake, and is never sent as a prompt either.
//! 4. The escape is a space: ` !x` (a space before the `!`) is an ordinary message, sent as typed, space included.
//!
//! # Putting a message back
//!
//! A message that goes back into the composer (a queued one returned, one taken back with ↑) must send as itself when
//! Enter is pressed again, so it goes back as [`escaped_with`]: `/new`, which was sent as `//new`, comes back as `//new`.
//! For every text the composer can send, `classify_with(escaped_with(m, s), s) == Message(m)`. Two kinds of message the escape cannot
//! write: a single line that is `//` and a command-shaped word (`//new`), because the line rule takes one slash from it
//! whatever is put before, and a text that starts with `!`, because the composer's `!` is a shell line whatever follows.
//! [`classify_with`] never makes either (a message that starts with `!` can only come from a journal another client wrote,
//! an edit of it for example); the first is returned as it is, and the second with the one space that makes it a
//! message, so what returns to the composer never runs a command.

use std::fmt;

use crate::event::SkillCommand;

/// How a command takes its argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// No argument.
    NoArgument,
    /// At most one word, written as the placeholder in the usage (`/model [NAME]`).
    OptionalWord(&'static str),
    /// Exactly two words, written as the placeholders in the usage (`/set KEY VALUE`); none at all is the command bare,
    /// which the chat answers by naming what it takes.
    TwoWords(&'static str, &'static str),
    /// Any words, written as one placeholder in the usage (`/todo [change]`); the command reads them itself, and its
    /// help names them.
    Words(&'static str),
}

/// The table: every command is one row, and a row that lacks a field does not compile. The columns are the variant, the
/// word typed after the `/`, the argument's shape, the one line `/help` and the docs say, and what the command asks of
/// the chat.
macro_rules! table {
    ($($variant:ident: $word:literal, $shape:expr, $help:literal, $asks:literal;)+) => {
        /// A command's name: one variant per row of the table.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Name {
            $(
                #[doc = $help]
                $variant,
            )+
        }

        impl Name {
            /// Every command, in the order `/help` lists them.
            pub(crate) const ALL: &'static [Name] = &[$(Name::$variant),+];

            /// The word typed after the `/`.
            #[must_use]
            pub(crate) const fn word(self) -> &'static str {
                match self {
                    $(Name::$variant => $word,)+
                }
            }

            /// How the command takes its argument.
            #[must_use]
            pub(crate) const fn shape(self) -> Shape {
                match self {
                    $(Name::$variant => $shape,)+
                }
            }

            /// The one line that says what the command does.
            #[must_use]
            pub(crate) const fn help(self) -> &'static str {
                match self {
                    $(Name::$variant => $help,)+
                }
            }
        }

        /// The table's column that only the docs read: what each command asks of the chat, in a sentence, which the tests
        /// check against `docs/commands.md`.
        #[cfg(test)]
        mod asks {
            use super::Name;

            impl Name {
                /// What the command asks of the chat, in a sentence.
                #[must_use]
                pub(crate) const fn asks(self) -> &'static str {
                    match self {
                        $(Name::$variant => $asks,)+
                    }
                }
            }
        }
    };
}

table! {
    Help: "help", Shape::NoArgument,
        "list these commands",
        "nothing: its rows are drawn in the transcript, never journaled and never sent";
    Sessions: "sessions", Shape::NoArgument,
        "the saved sessions of this folder; Enter opens one (Ctrl-O)",
        "the saved sessions listed, as Ctrl-O asks it";
    Tree: "tree", Shape::NoArgument,
        "the conversation's tree; Enter goes to a node (Ctrl-T)",
        "the tree asked for as Ctrl-T asks it: opened, or the reason there is none";
    New: "new", Shape::NoArgument,
        "a new session in this folder, here; this one stays saved",
        "a new session in this folder, once no turn is running and no card is waiting";
    Edit: "edit", Shape::NoArgument,
        "write the message in your editor (Ctrl-G)",
        "the editor opened on an empty file, once the terminal is handed over: what the file holds when the editor ends is the composer's text, and nothing is sent";
    Compact: "compact", Shape::NoArgument,
        "summarize the conversation so far to free context",
        "the engine asked for a summary of the earlier turns, once no turn is running: one compaction entry replaces them in what is sent, and the transcript keeps every row";
    Model: "model", Shape::OptionalWord("NAME"),
        "the model and engine in use; a name switches to another engine of the config",
        "nothing for the bare command: it is answered from what the screen holds; a name connects to that engine of the config file and moves the session onto it, between turns";
    Mode: "mode", Shape::OptionalWord("NAME"),
        "how much the chat may do without asking: ask, edits, plan or all (Shift-Tab cycles)",
        "the mode asked for, once the chat has switched to it: the status line shows it, and without a name the modes are listed";
    Mcp: "mcp", Shape::NoArgument,
        "the MCP servers of the config file and how each started",
        "the servers' state, read now: the chat answers with one card a server, which the UI draws in the transcript";
    Memory: "memory", Shape::NoArgument,
        "the notes earlier sessions saved, and the files they are in",
        "the notes files read now: the chat answers with each file's path and lines, in the transcript";
    Todo: "todo", Shape::Words("change"),
        "the todo list with numbers; add TEXT, done N, drop N or clear change it between runs",
        "nothing for the bare command: the list is drawn from what the screen holds; add, done, drop and clear change it once no run is going, recorded in the session's journal, and the model is told at the end of your next message";
    Skills: "skills", Shape::NoArgument,
        "the Agent Skills loaded for this session",
        "the loaded, unlisted, skipped and shadowed skills: the chat answers with their list, which the UI draws in the transcript";
    Hooks: "hooks", Shape::Words("trust"),
        "the lifecycle hooks configured for this session; `trust` or `untrust` manages repository hooks",
        "the configured hooks and whether any failed in the last run, or repository hooks trusted/untrusted and persisted to your config file";
    Stats: "stats", Shape::NoArgument,
        "last run and session speed: tokens a second, prompt processing, first token",
        "the speed figures read now: the chat answers with one row a model request of the last run and a row of the session's totals, which the UI draws in the transcript";
    Config: "config", Shape::NoArgument,
        "the settings in force, each with where it came from",
        "the settings read now: the chat answers with a row a setting, its value and its source (a flag, an environment variable, the config file, the default, or this chat's own /set), which the UI draws in the transcript";
    Set: "set", Shape::TwoWords("KEY", "VALUE"),
        "change what is shown, for this chat only (a bare /set names the keys); the config file is not written",
        "the choice changed in this chat's screen and drawn at once, or refused by name (a setting that would change what the session sends is refused, with the reason); nothing is written to the config file";
    Theme: "theme", Shape::OptionalWord("NAME"),
        "the colour palette in use; a name switches it for this chat",
        "nothing: the palette changes in this chat's screen at once, or a bare /theme lists the palettes";
    Thinking: "thinking", Shape::NoArgument,
        "how the model's reasoning is shown: whole, one row a thought, or not at all (show.thinking); each press is the next",
        "the next value of show.thinking for this chat only, as /set thinking VALUE makes it: the chat answers with the choice in a row, and nothing is written to the config file";
    Inspect: "inspect", Shape::NoArgument,
        "inspect reasoning and tool activity from this session (Ctrl-X)",
        "nothing: opens the inspector overlay over this session's recorded thoughts and tool runs";
    Quit: "quit", Shape::NoArgument,
        "leave the chat (Ctrl-D)",
        "the chat ended, as Ctrl-D on an empty composer ends it";
}

impl Name {
    /// The command whose word is exactly `word`.
    fn find(word: &str) -> Option<Name> {
        Name::ALL.iter().copied().find(|name| name.word() == word)
    }

    /// What is typed to use it: `/model [NAME]`, `/new`.
    #[must_use]
    pub(crate) fn usage(self) -> String {
        match self.shape() {
            Shape::NoArgument => format!("/{}", self.word()),
            Shape::OptionalWord(placeholder) | Shape::Words(placeholder) => {
                format!("/{} [{placeholder}]", self.word())
            }
            Shape::TwoWords(first, second) => format!("/{} {first} {second}", self.word()),
        }
    }
}

/// A command's argument word: one non-empty word, as typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Word(String);

impl Word {
    /// The word.
    #[must_use]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// A command with its typed argument. Adding a [`Name`] without a variant here does not compile: the function that
/// builds a command from a name matches every name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// `/help`.
    Help,
    /// `/sessions`.
    Sessions,
    /// `/tree`.
    Tree,
    /// `/new`.
    New,
    /// `/edit`.
    Edit,
    /// `/compact`.
    Compact,
    /// `/model` with the engine or model asked for, when one was.
    Model(Option<Word>),
    /// `/mode` with the mode asked for, when one was.
    Mode(Option<Word>),
    /// `/mcp`.
    Mcp,
    /// `/memory`.
    Memory,
    /// `/todo` with the words typed after it, when there were any.
    Todo(Option<Word>),
    /// `/skills`.
    Skills,
    /// `/hooks` with an optional subcommand (`trust` or `untrust`).
    Hooks(Option<Word>),
    /// `/stats`.
    Stats,
    /// `/config`.
    Config,
    /// `/set` with the key and the value typed after it, when both were.
    Set(Option<(Word, Word)>),
    /// `/theme` with the palette or mode name asked for, when one was.
    Theme(Option<Word>),
    /// `/thinking`.
    Thinking,
    /// `/inspect`.
    Inspect,
    /// `/quit`.
    Quit,
}

impl Command {
    /// The command `name` names with its argument, as [`Shape::take`] already checked it against the name's shape.
    fn build(name: Name, argument: Option<&str>) -> Command {
        match name {
            Name::Help => Command::Help,
            Name::Sessions => Command::Sessions,
            Name::Tree => Command::Tree,
            Name::New => Command::New,
            Name::Edit => Command::Edit,
            Name::Compact => Command::Compact,
            Name::Model => Command::Model(argument.map(|word| Word(word.to_owned()))),
            Name::Mode => Command::Mode(argument.map(|word| Word(word.to_owned()))),
            Name::Mcp => Command::Mcp,
            Name::Memory => Command::Memory,
            Name::Todo => Command::Todo(argument.map(|words| Word(words.to_owned()))),
            Name::Skills => Command::Skills,
            Name::Hooks => Command::Hooks(argument.map(|word| Word(word.to_owned()))),
            Name::Stats => Command::Stats,
            Name::Config => Command::Config,
            Name::Set => Command::Set(argument.and_then(|rest| {
                rest.split_once(char::is_whitespace)
                    .map(|(key, value)| (Word(key.to_owned()), Word(value.trim().to_owned())))
            })),
            Name::Theme => Command::Theme(argument.map(|word| Word(word.to_owned()))),
            Name::Thinking => Command::Thinking,
            Name::Inspect => Command::Inspect,
            Name::Quit => Command::Quit,
        }
    }
}

/// Why a command's arguments were refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// The command takes no argument and was given one.
    NoArgument,
    /// The command takes one word, written as the placeholder, and was given more.
    OneWord(&'static str),
    /// The command takes two words, written as the placeholders, and was given one or more.
    TwoWords(&'static str, &'static str),
}

impl Why {
    /// The refusal's reason, naming `command` (`/new takes no argument`).
    #[must_use]
    pub(crate) fn says(self, command: Name) -> String {
        match self {
            Why::NoArgument => format!("/{} takes no argument", command.word()),
            Why::OneWord(placeholder) => {
                format!("/{} takes at most one {placeholder}", command.word())
            }
            Why::TwoWords(first, second) => {
                format!("/{} takes a {first} and a {second}", command.word())
            }
        }
    }
}

impl Shape {
    /// The argument `rest` (what follows the name, trimmed) is, `None` when there is none.
    fn take(self, rest: &str) -> Result<Option<&str>, Why> {
        if rest.is_empty() {
            return Ok(None);
        }
        match self {
            Shape::NoArgument => Err(Why::NoArgument),
            Shape::OptionalWord(placeholder) => {
                if rest.contains(char::is_whitespace) {
                    Err(Why::OneWord(placeholder))
                } else {
                    Ok(Some(rest))
                }
            }
            Shape::TwoWords(first, second) => {
                if rest.split_whitespace().count() == 2 {
                    Ok(Some(rest))
                } else {
                    Err(Why::TwoWords(first, second))
                }
            }
            Shape::Words(_) => Ok(Some(rest)),
        }
    }
}

/// What the composer's text is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// A message for the model, as it is to be sent (the escape's one slash already dropped).
    Message(String),
    /// A command.
    Command(Command),
    /// A loaded Agent Skill invoked as `/<name> [text]`.
    Skill {
        /// The skill's name.
        name: String,
        /// Optional extra text typed after the skill's name.
        text: Option<String>,
    },
    /// A command line whose word names no command.
    Unknown {
        /// The word, as typed.
        name: String,
        /// The nearest command's word, within two edits.
        near: Option<&'static str>,
    },
    /// A command given arguments its shape does not take.
    Malformed {
        /// The command.
        command: Name,
        /// What was wrong.
        why: Why,
    },
    /// A shell line: the command that follows the `!`, to run without the model.
    Shell(String),
    /// A `!` line that cannot run.
    ShellRefused(ShellWhy),
}

/// Why a `!` line was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellWhy {
    /// Nothing but blanks follow the `!`.
    Empty,
    /// The draft has several lines.
    ManyLines,
}

/// `text` (what follows a `/`) split into a command's word and its argument text, when it is command-shaped: the word
/// is ASCII letters up to the first white space, and is empty only when nothing follows it (a bare `/`).
fn shaped(text: &str) -> Option<(&str, &str)> {
    let (word, rest) = match text.find(char::is_whitespace) {
        Some(end) => {
            let (word, rest) = text.split_at(end);
            (word, rest.trim_start())
        }
        None => (text, ""),
    };
    let letters = word.chars().all(|c| c.is_ascii_alphabetic());
    (letters && (!word.is_empty() || rest.is_empty())).then_some((word, rest))
}

/// Splits `text` (what follows a `/`) at the first white space into `(word, rest)` when `word` is non-empty.
fn split_word(text: &str) -> Option<(&str, &str)> {
    let (word, rest) = match text.find(char::is_whitespace) {
        Some(end) => {
            let (word, rest) = text.split_at(end);
            (word, rest.trim_start())
        }
        None => (text, ""),
    };
    (!word.is_empty()).then_some((word, rest))
}

/// The words of the slash commands, in the order `/help` lists them: the table a text that names a command is checked
/// against.
#[must_use]
pub fn words() -> Vec<&'static str> {
    Name::ALL.iter().map(|name| name.word()).collect()
}

/// What `text`, as the composer holds it, is, by the module's line rule with loaded `skills` available as
/// `/<name> [text]`. Built-in commands always win on a clash with a skill of the same name.
#[must_use]
pub(crate) fn classify_with(text: &str, skills: &[SkillCommand]) -> Line {
    if let Some(after) = text.strip_prefix('!') {
        return shell_line(after);
    }
    let body = text.trim_end();
    let Some(after) = body.strip_prefix('/') else {
        return Line::Message(text.to_owned());
    };
    if body.contains(['\n', '\r']) {
        return Line::Message(text.to_owned());
    }
    if let Some(escaped) = after.strip_prefix('/') {
        // `//x` sends `/x`; any other `//` text is a message already, and is sent as it is.
        let is_skill = split_word(escaped)
            .is_some_and(|(word, _)| skills.iter().any(|skill| skill.name == word));
        return if shaped(escaped).is_some() || is_skill {
            Line::Message(text.strip_prefix('/').unwrap_or(text).to_owned())
        } else {
            Line::Message(text.to_owned())
        };
    }
    if let Some((word, rest)) = split_word(after) {
        if let Some(name) = Name::find(word) {
            return match name.shape().take(rest) {
                Ok(argument) => Line::Command(Command::build(name, argument)),
                Err(why) => Line::Malformed { command: name, why },
            };
        }
        if skills.iter().any(|skill| skill.name == word) {
            let extra = (!rest.is_empty()).then(|| rest.to_owned());
            return Line::Skill {
                name: word.to_owned(),
                text: extra,
            };
        }
    }
    let Some((word, _)) = shaped(after) else {
        return Line::Message(text.to_owned());
    };
    Line::Unknown {
        name: word.to_owned(),
        near: near(word).map(Name::word),
    }
}

/// The shell line whose text after the `!` is `after`, by the module's shell line rule.
fn shell_line(after: &str) -> Line {
    let body = after.trim_end();
    if body.trim_start().is_empty() {
        Line::ShellRefused(ShellWhy::Empty)
    } else if body.contains(['\n', '\r']) {
        Line::ShellRefused(ShellWhy::ManyLines)
    } else {
        Line::Shell(body.trim_start().to_owned())
    }
}

/// The composer text that sends `message`: the message as it is when [`classify_with`] already takes it for a message,
/// else with the second `/` the escape needs put before it (`/new` is written `//new`, and a loaded skill `/audit` is
/// written `//audit`). A message that is already `//` and a command- or skill-shaped word has no such text (see the
/// module's docs) and is returned as it is; one that starts with `!` is returned with a space before it, the one change
/// that makes it a message and never a command.
#[must_use]
pub(crate) fn escaped_with(message: &str, skills: &[SkillCommand]) -> String {
    match classify_with(message, skills) {
        Line::Message(_) => message.to_owned(),
        Line::Command(_) | Line::Skill { .. } | Line::Unknown { .. } | Line::Malformed { .. } => {
            format!("/{message}")
        }
        Line::Shell(_) | Line::ShellRefused(_) => format!(" {message}"),
    }
}

/// How many edits (one character inserted, removed or replaced) take `a` to `b`.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (row, ca) in a.chars().enumerate() {
        let mut current = Vec::with_capacity(previous.len());
        current.push(row + 1);
        for (column, cb) in b.iter().enumerate() {
            let left = current.last().copied().unwrap_or(0);
            let up = previous.get(column + 1).copied().unwrap_or(0);
            let diagonal = previous.get(column).copied().unwrap_or(0);
            current.push(
                (diagonal + usize::from(ca != *cb))
                    .min(left + 1)
                    .min(up + 1),
            );
        }
        previous = current;
    }
    previous.last().copied().unwrap_or(0)
}

/// The most edits at which a name is offered for a word that names no command.
const NEAR: usize = 2;

/// The command nearest to `word` within [`NEAR`] edits; the first in the table's order when two are as near.
fn near(word: &str) -> Option<Name> {
    Name::ALL
        .iter()
        .copied()
        .map(|name| (distance(word, name.word()), name))
        .filter(|(edits, _)| *edits <= NEAR)
        .min_by_key(|(edits, _)| *edits)
        .map(|(_, name)| name)
}

/// What the composer's text offers while it is a `/` and letters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// The commands whose words start with the letters, in the table's order; never empty.
    Names(Vec<Name>),
    /// No command starts with them: the nearest, within two edits.
    DidYouMean(Name),
    /// The text starts with `!`: Enter runs it as a command, without the model ([`Line::Shell`]), or refuses it by name.
    Shell,
}

/// The fewest letters typed before the hint offers a near name for them. One or two letters are within [`NEAR`] edits of
/// most names, so a name offered for them is a guess made while the person is still typing (`/x` is not `/new`); the
/// refusal after Enter offers the nearest name for any word, because the word is then whole.
const SUGGEST_FROM: usize = 3;

/// What `text` offers: a `!` first with a command after it, on one line, is a shell line ([`Offer::Shell`]: the hint
/// says what Enter does, so only a draft Enter would run); a `/` followed by ASCII letters and nothing else offers
/// commands (a bare `/` offers every command); `None` for any other text, for a `!` with no command or with several
/// lines (Enter refuses those by name and runs nothing), for letters that no command starts and none is near, and for
/// fewer than [`SUGGEST_FROM`] letters that no command starts.
#[must_use]
pub(crate) fn offer(text: &str) -> Option<Offer> {
    if let Some(after) = text.strip_prefix('!') {
        return matches!(shell_line(after), Line::Shell(_)).then_some(Offer::Shell);
    }
    let typed = text.strip_prefix('/')?;
    if !typed.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let starts: Vec<Name> = Name::ALL
        .iter()
        .copied()
        .filter(|name| name.word().starts_with(typed))
        .collect();
    if starts.is_empty() {
        if typed.len() < SUGGEST_FROM {
            return None;
        }
        near(typed).map(Offer::DidYouMean)
    } else {
        Some(Offer::Names(starts))
    }
}

/// The composer text written when completing `name`: `/word`, plus a trailing space when the command takes an argument.
#[must_use]
pub(crate) fn written_name(name: Name) -> String {
    let tail = match name.shape() {
        Shape::NoArgument => "",
        Shape::OptionalWord(_) | Shape::TwoWords(..) | Shape::Words(_) => " ",
    };
    format!("/{}{tail}", name.word())
}

/// What Tab makes of `text`: the one command it offers written out (with a space after it when the command takes an
/// argument); `None` when the offer is not exactly one name, or the text already is that.
#[must_use]
pub(crate) fn completed(text: &str) -> Option<String> {
    let Some(Offer::Names(names)) = offer(text) else {
        return None;
    };
    let [name] = names.as_slice() else {
        return None;
    };
    Some(written_name(*name)).filter(|written| written != text)
}

impl fmt::Display for Name {
    /// `/help`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}", self.word())
    }
}

pub(crate) mod rows;
#[cfg(test)]
mod tests;
