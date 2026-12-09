//! The command line, parsed by hand from one table (no argument-parsing crate: the grammar is small and every refusal
//! names its flag and its next step). The table also writes `--help`, so a flag exists in the parser and in the help
//! text or in neither.
//!
//! ```text
//! tongs run --endpoint URL --script FILE [--model NAME] [--reuse SPEC] [--exclusive] [--state-dir DIR]
//!           [--key-env NAME] [--show] [--events]
//! tongs --help | -h | help        tongs --version | -V
//! ```
//!
//! A value is the next argument or follows an `=` (`--model=NAME`); a value that starts with `--` is taken only after
//! an `=`, so a forgotten value is a refusal, not a model called `--script`.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

/// One flag of `tongs run`.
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
pub(crate) const RUN_FLAGS: [Flag; 9] = [
    Flag {
        name: "--endpoint",
        value: Some("URL"),
        required: true,
        about: "the server's base URL, e.g. http://127.0.0.1:8080 (tongs adds /v1/chat/completions itself)",
    },
    Flag {
        name: "--script",
        value: Some("FILE"),
        required: true,
        about: "the file of directives to run (format below)",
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

/// The arguments of `tongs run`, checked for shape; their values are checked where they are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunArgs {
    pub(crate) endpoint: String,
    pub(crate) script: PathBuf,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
    pub(crate) show: bool,
    pub(crate) events: bool,
}

/// Which help text to print.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Topic {
    /// `tongs --help`.
    Top,
    /// `tongs run --help`.
    Run,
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
}

/// Why a command line is not accepted; every variant names the flag or word it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArgError {
    /// No argument at all.
    NoCommand,
    /// The first argument is not a command.
    UnknownCommand { given: String },
    /// A flag `tongs run` does not have.
    UnknownFlag { flag: String },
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
    /// A word that is not a flag where `tongs run` takes only flags.
    UnexpectedArgument { given: String },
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
                "no command was given — type `tongs run --endpoint URL --script FILE`, or `tongs --help`",
            ),
            Self::UnknownCommand { given } => write!(
                f,
                "`{}` is not a command — the command is `run`; type `tongs --help`",
                quoted(given)
            ),
            Self::UnknownFlag { flag } => write!(
                f,
                "{} is not a flag of `tongs run` — type `tongs run --help` for the flags",
                quoted(flag)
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
            Self::UnexpectedArgument { given } => write!(
                f,
                "`{}` is not a flag, and `tongs run` takes flags only — put prompts in a script file (a `user TEXT` line) and pass `--script FILE`",
                quoted(given)
            ),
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

/// The flag of `tongs run` with this name.
fn flag_named(name: &str) -> Option<&'static Flag> {
    RUN_FLAGS.iter().find(|flag| flag.name == name)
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

/// Reads the arguments after `tongs run`.
fn parse_run(args: &[OsString]) -> Result<RunArgs, ArgError> {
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
                given: text.to_owned(),
            });
        }
        let (name, inline) = match text.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (text, None),
        };
        let Some(flag) = flag_named(name) else {
            return Err(ArgError::UnknownFlag {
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
    if let Some(flag) = RUN_FLAGS
        .iter()
        .find(|flag| flag.required && !given.has(flag.name))
    {
        return Err(ArgError::MissingFlag {
            flag: flag.name,
            value: placeholder(flag),
            about: flag.about,
        });
    }
    // R4 reason: both are required flags, and the check above has returned if either is missing.
    Ok(RunArgs {
        endpoint: given.text("--endpoint")?.unwrap_or_default(),
        script: given
            .value("--script")
            .map(PathBuf::from)
            .unwrap_or_default(),
        model: given.text("--model")?,
        reuse: given.text("--reuse")?,
        exclusive: given.has("--exclusive"),
        state_dir: given.value("--state-dir").map(PathBuf::from),
        key_env: given.text("--key-env")?,
        show: given.has("--show"),
        events: given.has("--events"),
    })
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
        other => Err(ArgError::UnknownCommand {
            given: other.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests;
