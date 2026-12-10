//! The command line, parsed by hand from one table (no argument-parsing crate: the grammar is small and every refusal
//! names its flag and its next step). The table also writes `--help`, so a flag exists in the parser and in the help
//! text or in neither.
//!
//! ```text
//! tongs run --script FILE [--endpoint URL] [--engine NAME] [--config FILE] [--model NAME] [--reuse SPEC]
//!           [--exclusive] [--state-dir DIR] [--key-env NAME] [--show] [--events]
//! tongs chat [--endpoint URL] [--engine NAME] [--config FILE] [--session ID | --new] [--work DIR] [--no-tools]
//!            [--theme NAME] [--reduced-motion] [--model NAME] [--reuse SPEC] [--exclusive] [--state-dir DIR]
//!            [--key-env NAME]
//! tongs config [--config FILE] [--engine NAME] [--init]
//! tongs --help | -h | help        tongs --version | -V        tongs run --help        tongs chat --help
//! ```
//!
//! A value is the next argument or follows an `=` (`--model=NAME`); a value that starts with `--` is taken only after
//! an `=`, so a forgotten value is a refusal, not a model called `--script`.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use crate::config::Flags;

/// A command that takes flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verb {
    /// `tongs run`.
    Run,
    /// `tongs chat`.
    Chat,
    /// `tongs sessions list`.
    Sessions,
    /// `tongs config`.
    Config,
}

impl Verb {
    /// The command as typed.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Chat => "chat",
            Self::Sessions => "sessions",
            Self::Config => "config",
        }
    }

    /// The command's flags, in the order `--help` lists them.
    const fn flags(self) -> &'static [Flag] {
        match self {
            Self::Run => &RUN_FLAGS,
            Self::Chat => &CHAT_FLAGS,
            Self::Sessions => &SESSIONS_FLAGS,
            Self::Config => &CONFIG_FLAGS,
        }
    }
}

/// One flag of a command.
pub(crate) struct Flag {
    /// The flag as typed, with its dashes.
    pub(crate) name: &'static str,
    /// The placeholder of its value, or `None` for a switch.
    pub(crate) value: Option<&'static str>,
    /// Whether the command refuses to run without it.
    pub(crate) required: bool,
    /// What it is, as a noun phrase: `--help` prints it and a missing flag's refusal quotes it.
    pub(crate) about: &'static str,
}

/// Every flag of `tongs run`, in the order `--help` lists them.
pub(crate) const RUN_FLAGS: [Flag; 11] = [
    Flag {
        name: "--endpoint",
        value: Some("URL"),
        required: false,
        about: "the server's address, e.g. http://127.0.0.1:8080 (tongs adds /v1/chat/completions), or a hosted API's base ending in its version, e.g. https://host/api/v4 (required unless $TONGS_ENDPOINT or the chosen engine gives one)",
    },
    Flag {
        name: "--script",
        value: Some("FILE"),
        required: true,
        about: "the file of directives to run (format below)",
    },
    Flag {
        name: "--engine",
        value: Some("NAME"),
        required: false,
        about: "an entry of `engines` in the config file; without it, the file's `default` (rule below); with it, $TONGS_ENDPOINT is not read",
    },
    Flag {
        name: "--config",
        value: Some("FILE"),
        required: false,
        about: "the config file (place below)",
    },
    Flag {
        name: "--model",
        value: Some("NAME"),
        required: false,
        about: "the model to ask for; without it, the one the server serves",
    },
    Flag {
        name: "--reuse",
        value: Some("SPEC"),
        required: false,
        about: "the reuse fact that backs a floor (forms below); without it every verdict with counts is no_floor",
    },
    Flag {
        name: "--exclusive",
        value: None,
        required: false,
        about: "tongs is the server's only client, so a request below its floor is `missed`, not `unknown`",
    },
    Flag {
        name: "--state-dir",
        value: Some("DIR"),
        required: false,
        about: "where the journal lives (default below)",
    },
    Flag {
        name: "--key-env",
        value: Some("NAME"),
        required: false,
        about: "the environment variable that holds the bearer key; the key itself is never a flag",
    },
    Flag {
        name: "--show",
        value: None,
        required: false,
        about: "also print the answer's text to stdout as it streams",
    },
    Flag {
        name: "--events",
        value: None,
        required: false,
        about: "also print every event as a JSON line to stderr (schema below)",
    },
];

/// Every flag of `tongs chat`, in the order `--help` lists them. The server's flags are `tongs run`'s.
pub(crate) const CHAT_FLAGS: [Flag; 14] = [
    Flag {
        name: "--endpoint",
        value: Some("URL"),
        required: false,
        about: "the server's base URL, e.g. http://127.0.0.1:8080; without it, the endpoint of the engine --engine names, else $TONGS_ENDPOINT, else the file's default engine's",
    },
    Flag {
        name: "--engine",
        value: Some("NAME"),
        required: false,
        about: "an entry of `engines` in the config file; without it, the file's `default` (rule below); with it, $TONGS_ENDPOINT is not read",
    },
    Flag {
        name: "--config",
        value: Some("FILE"),
        required: false,
        about: "the config file (place below)",
    },
    Flag {
        name: "--session",
        value: Some("ID"),
        required: false,
        about: "reopen this session: its transcript comes back and the next prompt goes on from it",
    },
    Flag {
        name: "--new",
        value: None,
        required: false,
        about: "start a new session (the default)",
    },
    Flag {
        name: "--work",
        value: Some("DIR"),
        required: false,
        about: "the folder the tools may read and change; without it, the current directory",
    },
    Flag {
        name: "--no-tools",
        value: None,
        required: false,
        about: "list no tools: the model only talks",
    },
    Flag {
        name: "--theme",
        value: Some("NAME"),
        required: false,
        about: "dark or light; without it, the config file's `theme`, else dark",
    },
    Flag {
        name: "--reduced-motion",
        value: None,
        required: false,
        about: "nothing moves on screen; the counters alone show time passing (the config file's `reduced_motion` turns it on too)",
    },
    Flag {
        name: "--model",
        value: Some("NAME"),
        required: false,
        about: "the model to ask for; without it, the one the server serves",
    },
    Flag {
        name: "--reuse",
        value: Some("SPEC"),
        required: false,
        about: "the reuse fact that backs each turn's floor (tongs run --help lists the forms); without it, no_floor",
    },
    Flag {
        name: "--exclusive",
        value: None,
        required: false,
        about: "tongs is the server's only client, so a request below its floor is `missed`, not `unknown`",
    },
    Flag {
        name: "--state-dir",
        value: Some("DIR"),
        required: false,
        about: "where the journals live (default as for tongs run)",
    },
    Flag {
        name: "--key-env",
        value: Some("NAME"),
        required: false,
        about: "the environment variable that holds the bearer key; the key itself is never a flag",
    },
];

/// The flags of `tongs sessions list`.
pub(crate) const SESSIONS_FLAGS: [Flag; 1] = [Flag {
    name: "--state-dir",
    value: Some("DIR"),
    required: false,
    about: "where the journals live (default as for tongs run)",
}];

/// The flags of `tongs config`.
pub(crate) const CONFIG_FLAGS: [Flag; 3] = [
    Flag {
        name: "--config",
        value: Some("FILE"),
        required: false,
        about: "the config file to read, or with --init to write (place below)",
    },
    Flag {
        name: "--engine",
        value: Some("NAME"),
        required: false,
        about: "show the settings of this engine instead of the file's `default`",
    },
    Flag {
        name: "--init",
        value: None,
        required: false,
        about: "write a starter config file where the config goes, only if there is none",
    },
];

/// The arguments of `tongs config`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfigArgs {
    /// `--config`.
    pub(crate) config: Option<PathBuf>,
    /// `--engine`.
    pub(crate) engine: Option<String>,
    /// `--init`.
    pub(crate) init: bool,
}

/// The arguments of `tongs sessions list`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionsArgs {
    /// `--state-dir`.
    pub(crate) state_dir: Option<PathBuf>,
}

/// The arguments of `tongs run`, checked for shape; their values are checked where they are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunArgs {
    /// `--endpoint`, when given; the environment or the chosen engine may give it instead.
    pub(crate) endpoint: Option<String>,
    pub(crate) script: PathBuf,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
    pub(crate) show: bool,
    pub(crate) events: bool,
}

impl RunArgs {
    /// What the run's flags say of the settings.
    pub(crate) fn flags(&self) -> Flags<'_> {
        Flags {
            engine: self.engine.as_deref(),
            endpoint: self.endpoint.as_deref(),
            model: self.model.as_deref(),
            reuse: self.reuse.as_deref(),
            exclusive: self.exclusive,
            key_env: self.key_env.as_deref(),
            ..Flags::default()
        }
    }
}

/// Which session `tongs chat` talks in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    /// A new session (`--new`, the default).
    New,
    /// The session with this id, as typed (`--session ID`).
    Resume(String),
}

/// The arguments of `tongs chat`, checked for shape; their values are checked where they are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatArgs {
    /// `--endpoint`, when given.
    pub(crate) endpoint: Option<String>,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) opening: Opening,
    pub(crate) work: Option<PathBuf>,
    pub(crate) no_tools: bool,
    pub(crate) theme: Option<String>,
    pub(crate) reduced_motion: bool,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
}

impl ChatArgs {
    /// What the chat's flags say of the settings.
    pub(crate) fn flags(&self) -> Flags<'_> {
        Flags {
            engine: self.engine.as_deref(),
            endpoint: self.endpoint.as_deref(),
            model: self.model.as_deref(),
            reuse: self.reuse.as_deref(),
            exclusive: self.exclusive,
            key_env: self.key_env.as_deref(),
            theme: self.theme.as_deref(),
            reduced_motion: self.reduced_motion,
        }
    }
}

/// Which help text to print.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Topic {
    /// `tongs --help`.
    Top,
    /// `tongs run --help`.
    Run,
    /// `tongs chat --help`.
    Chat,
    /// `tongs sessions --help`.
    Sessions,
    /// `tongs config --help`.
    Config,
}

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// Print the version.
    Version,
    /// Print a help text.
    Help(Topic),
    /// Run a script.
    Run(RunArgs),
    /// Chat in the terminal.
    Chat(ChatArgs),
    /// List the sessions.
    Sessions(SessionsArgs),
    /// Show the config file and the settings it gives, or write a starter.
    Config(ConfigArgs),
}

/// Why a command line is not accepted; every variant names the flag or word it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArgError {
    /// No argument at all.
    NoCommand,
    /// The first argument is not a command.
    UnknownCommand { given: String },
    /// A flag the command does not have.
    UnknownFlag { verb: Verb, flag: String },
    /// A required flag is missing.
    MissingFlag {
        flag: &'static str,
        value: &'static str,
        about: &'static str,
    },
    /// A flag that takes a value has none.
    MissingValue {
        flag: &'static str,
        value: &'static str,
    },
    /// A switch was given a value with `=`.
    UnexpectedValue { flag: &'static str },
    /// A flag given twice.
    RepeatedFlag { flag: &'static str },
    /// A word that is not a flag where the command takes only flags.
    UnexpectedArgument { verb: Verb, given: String },
    /// Two flags that exclude each other were both given.
    ConflictingFlags {
        first: &'static str,
        second: &'static str,
    },
    /// `--help` or `--version` with another argument.
    TooManyArguments { count: usize },
    /// An argument or a value that is not UTF-8 where text is needed.
    NotUnicode { what: String },
}

impl ArgError {
    /// The name a script can match on.
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::NoCommand => "no_command",
            Self::UnknownCommand { .. } => "unknown_command",
            Self::UnknownFlag { .. } => "unknown_flag",
            Self::MissingFlag { .. } => "missing_flag",
            Self::MissingValue { .. } => "missing_value",
            Self::UnexpectedValue { .. } => "unexpected_value",
            Self::RepeatedFlag { .. } => "repeated_flag",
            Self::UnexpectedArgument { .. } => "unexpected_argument",
            Self::ConflictingFlags { .. } => "conflicting_flags",
            Self::TooManyArguments { .. } => "too_many_arguments",
            Self::NotUnicode { .. } => "not_unicode",
        }
    }
}

/// At most this many characters of an argument are quoted back.
// PIN(2026-12-09): design value; a prompt typed where a flag belongs is quoted for its start only.
const QUOTED: usize = 40;

/// `text`, cut to [`QUOTED`] characters with an ellipsis when longer.
fn quoted(text: &str) -> String {
    let mut shown: String = text.chars().take(QUOTED).collect();
    if text.chars().count() > QUOTED {
        shown.push('…');
    }
    shown
}

impl fmt::Display for ArgError {
    /// `<name>: <what> — <next step>` (R3, design §12).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.name())?;
        match self {
            Self::NoCommand => f.write_str(
                "no command was given — type `tongs chat --endpoint URL`, `tongs run --endpoint URL --script FILE`, or `tongs --help`",
            ),
            Self::UnknownCommand { given } => write!(
                f,
                "`{}` is not a command — the commands are `chat` and `run`; type `tongs --help`",
                quoted(given)
            ),
            Self::UnknownFlag { verb, flag } => write!(
                f,
                "{} is not a flag of `tongs {}` — type `tongs {} --help` for the flags",
                quoted(flag),
                verb.word(),
                verb.word()
            ),
            Self::MissingFlag { flag, value, about } => {
                write!(f, "{flag} is required — add `{flag} {value}`: {about}")
            }
            Self::MissingValue { flag, value } => write!(
                f,
                "{flag} takes a value — write `{flag} {value}`, or `{flag}={value}` for a value that starts with --"
            ),
            Self::UnexpectedValue { flag } => {
                write!(f, "{flag} takes no value — write `{flag}` alone")
            }
            Self::RepeatedFlag { flag } => write!(f, "{flag} was given twice — give it once"),
            Self::UnexpectedArgument {
                verb: Verb::Run,
                given,
            } => write!(
                f,
                "`{}` is not a flag, and `tongs run` takes flags only — put prompts in a script file (a `user TEXT` line) and pass `--script FILE`",
                quoted(given)
            ),
            Self::UnexpectedArgument {
                verb: Verb::Chat,
                given,
            } => write!(
                f,
                "`{}` is not a flag, and `tongs chat` takes flags only — start the chat and type the prompt there",
                quoted(given)
            ),
            Self::UnexpectedArgument {
                verb: Verb::Sessions,
                given,
            } => write!(
                f,
                "`{}` is not `list` or a flag — `tongs sessions list` lists the sessions, and `tongs chat --session ID` opens one",
                quoted(given)
            ),
            Self::UnexpectedArgument {
                verb: Verb::Config,
                given,
            } => write!(
                f,
                "`{}` is not a flag, and `tongs config` takes flags only — `tongs config` shows the settings, and `tongs config --init` writes a starter file",
                quoted(given)
            ),
            Self::ConflictingFlags { first, second } => {
                write!(f, "{first} and {second} exclude each other — give one of them")
            }
            Self::TooManyArguments { count } => write!(
                f,
                "{count} arguments were given where one is allowed — type `tongs --help` or `tongs --version` alone"
            ),
            Self::NotUnicode { what } => write!(
                f,
                "{what} is not valid UTF-8 — write it in UTF-8 (a file path may be anything, but a URL, a name and a spec may not)"
            ),
        }
    }
}

impl std::error::Error for ArgError {}

/// What was given for each flag: its value, or `None` for a switch that was set.
#[derive(Default)]
struct Given {
    entries: Vec<(&'static Flag, Option<OsString>)>,
}

/// The flag of `verb` with this name.
fn flag_named(verb: Verb, name: &str) -> Option<&'static Flag> {
    verb.flags().iter().find(|flag| flag.name == name)
}

impl Given {
    fn set(&mut self, flag: &'static Flag, value: Option<OsString>) -> Result<(), ArgError> {
        if self.has(flag.name) {
            return Err(ArgError::RepeatedFlag { flag: flag.name });
        }
        self.entries.push((flag, value));
        Ok(())
    }

    fn has(&self, name: &str) -> bool {
        self.entries.iter().any(|(flag, _)| flag.name == name)
    }

    fn value(&self, name: &str) -> Option<&OsString> {
        self.entries
            .iter()
            .find(|(flag, _)| flag.name == name)
            .and_then(|(_, value)| value.as_ref())
    }

    /// A value that must be text.
    fn text(&self, name: &str) -> Result<Option<String>, ArgError> {
        self.value(name)
            .map(|value| {
                value
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| ArgError::NotUnicode {
                        what: format!("the value of {name}"),
                    })
            })
            .transpose()
    }
}

/// The refusal for a flag that takes a value and was not given one.
const fn missing_value(flag: &Flag) -> ArgError {
    ArgError::MissingValue {
        flag: flag.name,
        value: placeholder(flag),
    }
}

/// The placeholder of a flag's value.
const fn placeholder(flag: &Flag) -> &'static str {
    match flag.value {
        Some(value) => value,
        None => "",
    }
}

/// Reads the flags after `tongs <verb>`, and checks that the required ones are there.
fn parse_flags(verb: Verb, args: &[OsString]) -> Result<Given, ArgError> {
    let mut given = Given::default();
    let mut awaiting: Option<&'static Flag> = None;
    for arg in args {
        if let Some(flag) = awaiting.take() {
            if arg.to_str().is_some_and(|text| text.starts_with("--")) {
                return Err(missing_value(flag));
            }
            given.set(flag, Some(arg.clone()))?;
            continue;
        }
        let Some(text) = arg.to_str() else {
            return Err(ArgError::NotUnicode {
                what: format!("the argument {}", arg.to_string_lossy()),
            });
        };
        if !text.starts_with('-') || text == "-" {
            return Err(ArgError::UnexpectedArgument {
                verb,
                given: text.to_owned(),
            });
        }
        let (name, inline) = match text.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (text, None),
        };
        let Some(flag) = flag_named(verb, name) else {
            return Err(ArgError::UnknownFlag {
                verb,
                flag: name.to_owned(),
            });
        };
        match (flag.value, inline) {
            (None, None) => given.set(flag, None)?,
            (None, Some(_)) => return Err(ArgError::UnexpectedValue { flag: flag.name }),
            (Some(_), Some(value)) => given.set(flag, Some(OsString::from(value)))?,
            (Some(_), None) => awaiting = Some(flag),
        }
    }
    if let Some(flag) = awaiting {
        return Err(missing_value(flag));
    }
    if let Some(flag) = verb
        .flags()
        .iter()
        .find(|flag| flag.required && !given.has(flag.name))
    {
        return Err(ArgError::MissingFlag {
            flag: flag.name,
            value: placeholder(flag),
            about: flag.about,
        });
    }
    Ok(given)
}

/// Reads the arguments after `tongs run`.
fn parse_run(args: &[OsString]) -> Result<RunArgs, ArgError> {
    let given = parse_flags(Verb::Run, args)?;
    Ok(RunArgs {
        endpoint: given.text("--endpoint")?,
        // R4 reason: `--script` is a required flag, and the check above has returned if it is missing.
        script: given
            .value("--script")
            .map(PathBuf::from)
            .unwrap_or_default(),
        engine: given.text("--engine")?,
        config: given.value("--config").map(PathBuf::from),
        model: given.text("--model")?,
        reuse: given.text("--reuse")?,
        exclusive: given.has("--exclusive"),
        state_dir: given.value("--state-dir").map(PathBuf::from),
        key_env: given.text("--key-env")?,
        show: given.has("--show"),
        events: given.has("--events"),
    })
}

/// Reads the arguments after `tongs chat`.
fn parse_chat(args: &[OsString]) -> Result<ChatArgs, ArgError> {
    let given = parse_flags(Verb::Chat, args)?;
    if given.has("--session") && given.has("--new") {
        return Err(ArgError::ConflictingFlags {
            first: "--session",
            second: "--new",
        });
    }
    Ok(ChatArgs {
        endpoint: given.text("--endpoint")?,
        engine: given.text("--engine")?,
        config: given.value("--config").map(PathBuf::from),
        opening: match given.text("--session")? {
            Some(id) => Opening::Resume(id),
            None => Opening::New,
        },
        work: given.value("--work").map(PathBuf::from),
        no_tools: given.has("--no-tools"),
        theme: given.text("--theme")?,
        reduced_motion: given.has("--reduced-motion"),
        model: given.text("--model")?,
        reuse: given.text("--reuse")?,
        exclusive: given.has("--exclusive"),
        state_dir: given.value("--state-dir").map(PathBuf::from),
        key_env: given.text("--key-env")?,
    })
}

/// Reads the arguments after `tongs config`.
fn parse_config(args: &[OsString]) -> Result<ConfigArgs, ArgError> {
    let given = parse_flags(Verb::Config, args)?;
    if given.has("--init") && given.has("--engine") {
        return Err(ArgError::ConflictingFlags {
            first: "--init",
            second: "--engine",
        });
    }
    Ok(ConfigArgs {
        config: given.value("--config").map(PathBuf::from),
        engine: given.text("--engine")?,
        init: given.has("--init"),
    })
}

/// The refusal of `tongs run` when no flag, variable or engine gave the server's address: the flag's own entry in the
/// table, so the help and the refusal say the same.
pub(crate) fn missing_endpoint() -> ArgError {
    let about =
        flag_named(Verb::Run, "--endpoint").map_or("the server's address", |flag| flag.about);
    ArgError::MissingFlag {
        flag: "--endpoint",
        value: "URL",
        about,
    }
}

/// Reads the command line, without the program name.
///
/// # Errors
///
/// The [`ArgError`] of the first argument that is not accepted, in command-line order; a missing required flag after
/// them all.
pub(crate) fn parse(args: &[OsString]) -> Result<Command, ArgError> {
    let Some((first, rest)) = args.split_first() else {
        return Err(ArgError::NoCommand);
    };
    let Some(word) = first.to_str() else {
        return Err(ArgError::UnknownCommand {
            given: first.to_string_lossy().into_owned(),
        });
    };
    match word {
        "--version" | "-V" | "--help" | "-h" | "help" if !rest.is_empty() => {
            Err(ArgError::TooManyArguments { count: args.len() })
        }
        "--version" | "-V" => Ok(Command::Version),
        "--help" | "-h" | "help" => Ok(Command::Help(Topic::Top)),
        "run" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Run))
        }
        "run" => parse_run(rest).map(Command::Run),
        "chat" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Chat))
        }
        "chat" => parse_chat(rest).map(Command::Chat),
        "sessions" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Sessions))
        }
        "sessions" => {
            // `list` is the one listing there is; it may be left out.
            let flags = rest
                .strip_prefix(&[OsString::from("list")][..])
                .unwrap_or(rest);
            let given = parse_flags(Verb::Sessions, flags)?;
            Ok(Command::Sessions(SessionsArgs {
                state_dir: given.value("--state-dir").map(PathBuf::from),
            }))
        }
        "config" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Config))
        }
        "config" => parse_config(rest).map(Command::Config),
        other => Err(ArgError::UnknownCommand {
            given: other.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests;
