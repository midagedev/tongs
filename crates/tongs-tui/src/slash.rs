use std::fmt;

use crate::event::SkillCommand;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    NoArgument,
    OptionalWord(&'static str),
    TwoWords(&'static str, &'static str),
    Words(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Conversation,
    Model,
    Tools,
    State,
    Look,
    Other,
}

impl Group {
    pub(crate) const ALL: [Group; 6] = [
        Group::Conversation,
        Group::Model,
        Group::Tools,
        Group::State,
        Group::Look,
        Group::Other,
    ];

    #[must_use]
    pub(crate) const fn title(self) -> &'static str {
        match self {
            Group::Conversation => "conversation",
            Group::Model => "model and permissions",
            Group::Tools => "tools",
            Group::State => "state",
            Group::Look => "look",
            Group::Other => "other",
        }
    }
}

macro_rules! table {
    ($($variant:ident: $word:literal, $shape:expr, $echoed:literal, $group:expr, $key:expr, $help:literal, $asks:literal;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Name {
            $(
                $variant,
            )+
        }

        impl Name {
            pub(crate) const ALL: &'static [Name] = &[$(Name::$variant),+];

            #[must_use]
            pub(crate) const fn word(self) -> &'static str {
                match self {
                    $(Name::$variant => $word,)+
                }
            }

            #[must_use]
            pub(crate) const fn shape(self) -> Shape {
                match self {
                    $(Name::$variant => $shape,)+
                }
            }

            #[must_use]
            pub(crate) const fn help(self) -> &'static str {
                match self {
                    $(Name::$variant => $help,)+
                }
            }

            #[must_use]
            pub(crate) const fn group(self) -> Group {
                match self {
                    $(Name::$variant => $group,)+
                }
            }

            #[must_use]
            pub(crate) const fn key(self) -> Option<&'static str> {
                match self {
                    $(Name::$variant => $key,)+
                }
            }

            #[must_use]
            pub(crate) const fn echoed(self) -> bool {
                match self {
                    $(Name::$variant => $echoed,)+
                }
            }
        }

        #[cfg(test)]
        mod asks {
            use super::Name;

            impl Name {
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
    Help: "help", Shape::NoArgument, true, Group::Other, None,
        "list these commands",
        "nothing: its rows are drawn in the transcript, never journaled and never sent";
    Quit: "quit", Shape::NoArgument, false, Group::Other, Some("ctrl+d"),
        "leave the chat",
        "the chat ended, as ctrl+d on an empty composer ends it";
    New: "new", Shape::NoArgument, false, Group::Conversation, None,
        "start a new session; this one stays saved",
        "a new session in this folder, once no turn is running and no card is waiting";
    Sessions: "sessions", Shape::NoArgument, false, Group::Conversation, Some("ctrl+o"),
        "open a saved session",
        "the saved sessions listed, as ctrl+o asks it";
    Tree: "tree", Shape::NoArgument, false, Group::Conversation, Some("ctrl+t"),
        "go back to an earlier message",
        "the tree asked for as ctrl+t asks it: opened, or the reason there is none";
    Edit: "edit", Shape::NoArgument, false, Group::Conversation, Some("ctrl+g"),
        "write the message in your editor",
        "the editor opened on an empty file, once the terminal is handed over: what the file holds when the editor ends is the composer's text, and nothing is sent";
    Compact: "compact", Shape::NoArgument, false, Group::Conversation, None,
        "summarize to free context",
        "the engine asked for a summary of the earlier turns, once no turn is running: one compaction entry replaces them in what is sent, and the transcript keeps every row";
    Model: "model", Shape::OptionalWord("NAME"), false, Group::Model, None,
        "switch the model",
        "nothing for the bare command: it is answered from what the screen holds; a name connects to that engine of the config file and moves the session onto it, between turns";
    Mode: "mode", Shape::OptionalWord("NAME"), false, Group::Model, Some("shift+tab"),
        "what may run without asking",
        "the mode asked for, once the chat has switched to it: the status line shows it, and without a name the modes are listed";
    Mcp: "mcp", Shape::NoArgument, true, Group::Tools, None,
        "MCP servers and how each started",
        "the servers' state, read now: the chat answers with one card a server, which the UI draws in the transcript";
    Memory: "memory", Shape::NoArgument, true, Group::Tools, None,
        "notes that earlier sessions saved",
        "the notes files read now: the chat answers with each file's path and lines, in the transcript";
    Todo: "todo", Shape::Words("change"), true, Group::Conversation, None,
        "the todo list; add TEXT, done N, drop N or clear",
        "nothing for the bare command: the list is drawn from what the screen holds; add, done, drop and clear change it once no run is going, recorded in the session's journal, and the model is told at the end of your next message";
    Jobs: "jobs", Shape::Words("action"), true, Group::Tools, None,
        "background jobs; N shows a log, kill N or all stops",
        "the list is drawn from what the screen holds and its follow view reads the log's last 16 KiB once a second; N reads the end of that job's log, and kill stops the job's process group (SIGTERM, then SIGKILL after the grace), during a turn too";
    Skills: "skills", Shape::NoArgument, true, Group::Tools, None,
        "skills loaded for this session",
        "the loaded, unlisted, skipped and shadowed skills: the chat answers with their list, which the UI draws in the transcript";
    Hooks: "hooks", Shape::Words("trust"), true, Group::Tools, None,
        "hooks that run; trust or untrust the repository's",
        "the configured hooks and whether any failed in the last run, or repository hooks trusted/untrusted and persisted to your config file";
    Stats: "stats", Shape::NoArgument, true, Group::State, None,
        "speed of the last run and the session",
        "the speed figures read now: the chat answers with one row a model request of the last run and a row of the session's totals, which the UI draws in the transcript";
    Server: "server", Shape::NoArgument, true, Group::State, None,
        "what the server reports now",
        "the server's status read now: the chat answers with its rows, apart from what was typed and never sent";
    Config: "config", Shape::NoArgument, true, Group::State, None,
        "settings in force and where each came from",
        "the settings read now: the chat answers with a row a setting, its value and its source (a flag, an environment variable, the config file, the default, or this chat's own /set), which the UI draws in the transcript";
    Set: "set", Shape::TwoWords("KEY", "VALUE"), true, Group::Look, None,
        "change what is shown, in this chat only",
        "the choice changed in this chat's screen and drawn at once, or refused by name (a setting that would change what the session sends is refused, with the reason); nothing is written to the config file";
    Theme: "theme", Shape::OptionalWord("NAME"), false, Group::Look, None,
        "change the colours",
        "nothing: the palette changes in this chat's screen at once, or a bare /theme lists the palettes";
    Thinking: "thinking", Shape::NoArgument, true, Group::Look, None,
        "show reasoning whole, in one row or not at all",
        "the next value of show.thinking for this chat only, as /set thinking VALUE makes it: the chat answers with the choice in a row, and nothing is written to the config file";
    Inspect: "inspect", Shape::NoArgument, false, Group::Conversation, Some("ctrl+x"),
        "look through the reasoning and tool runs",
        "nothing: opens the inspector overlay over this session's recorded thoughts and tool runs";
}

impl Name {
    fn find(word: &str) -> Option<Name> {
        Name::ALL.iter().copied().find(|name| name.word() == word)
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Word(String);

impl Word {
    #[must_use]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Sessions,
    Tree,
    New,
    Edit,
    Compact,
    Model(Option<Word>),
    Mode(Option<Word>),
    Mcp,
    Memory,
    Todo(Option<Word>),
    Jobs(Option<Word>),
    Skills,
    Hooks(Option<Word>),
    Stats,
    Server,
    Config,
    Set(Option<(Word, Word)>),
    Theme(Option<Word>),
    Thinking,
    Inspect,
    Quit,
}

impl Command {
    const fn name(&self) -> Name {
        match self {
            Command::Help => Name::Help,
            Command::Sessions => Name::Sessions,
            Command::Tree => Name::Tree,
            Command::New => Name::New,
            Command::Edit => Name::Edit,
            Command::Compact => Name::Compact,
            Command::Model(_) => Name::Model,
            Command::Mode(_) => Name::Mode,
            Command::Mcp => Name::Mcp,
            Command::Memory => Name::Memory,
            Command::Todo(_) => Name::Todo,
            Command::Jobs(_) => Name::Jobs,
            Command::Skills => Name::Skills,
            Command::Hooks(_) => Name::Hooks,
            Command::Stats => Name::Stats,
            Command::Server => Name::Server,
            Command::Config => Name::Config,
            Command::Set(_) => Name::Set,
            Command::Theme(_) => Name::Theme,
            Command::Thinking => Name::Thinking,
            Command::Inspect => Name::Inspect,
            Command::Quit => Name::Quit,
        }
    }

    // WHY: a bare `/set` is refused and keeps its text in the composer, so it draws no echo of its own.
    pub(crate) const fn echoed(&self) -> bool {
        self.name().echoed() && !matches!(self, Command::Set(None))
    }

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
            Name::Jobs => Command::Jobs(argument.map(|words| Word(words.to_owned()))),
            Name::Skills => Command::Skills,
            Name::Hooks => Command::Hooks(argument.map(|word| Word(word.to_owned()))),
            Name::Stats => Command::Stats,
            Name::Server => Command::Server,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    NoArgument,
    OneWord(&'static str),
    TwoWords(&'static str, &'static str),
}

impl Why {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    Message(String),
    Command(Command),
    Skill {
        name: String,
        text: Option<String>,
    },
    Unknown {
        name: String,
        near: Option<&'static str>,
    },
    Malformed {
        command: Name,
        why: Why,
    },
    Shell(String),
    ShellRefused(ShellWhy),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellWhy {
    Empty,
    ManyLines,
}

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

#[must_use]
pub fn words() -> Vec<&'static str> {
    Name::ALL.iter().map(|name| name.word()).collect()
}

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

const NEAR: usize = 2;

fn near(word: &str) -> Option<Name> {
    Name::ALL
        .iter()
        .copied()
        .map(|name| (distance(word, name.word()), name))
        .filter(|(edits, _)| *edits <= NEAR)
        .min_by_key(|(edits, _)| *edits)
        .map(|(_, name)| name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    Names(Vec<Name>),
    DidYouMean(Name),
    Shell,
}

const SUGGEST_FROM: usize = 3;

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

#[must_use]
pub(crate) fn written_name(name: Name) -> String {
    let tail = match name.shape() {
        Shape::NoArgument => "",
        Shape::OptionalWord(_) | Shape::TwoWords(..) | Shape::Words(_) => " ",
    };
    format!("/{}{tail}", name.word())
}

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
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}", self.word())
    }
}

pub(crate) mod rows;
#[cfg(test)]
mod tests;
