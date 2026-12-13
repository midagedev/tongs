//! Why the config file could not be found, read or used, as one enum (R3): each variant knows the line a person reads
//! and the exit code a script reads. None quotes a value from the file but [`Error::BadRule`] and
//! [`Error::BadFrozenGlob`], which show the rule or pattern (escaped, cut to one line) and the column of its fault; a key
//! is named by its path (`engines.zai.endpoint`).

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::PathBuf;

use tongs_core::tools::{FrozenGlobError, RuleError};

use super::file::{Name, Shape};
use super::keyboard_probe::Bound;
use super::path::{Named, NoPlace, VARIABLE};
use super::resolve::{
    ASK_BUDGET_VAR, BROWSER_GPU_VAR, ENDPOINT_VAR, KEYBOARD_PROBE_VAR, MOTION_WORDS, Pick,
    REDUCED_MOTION_VAR,
};
use crate::effort::NotIncreasing;
use crate::exit::Exit;

/// Why the config file, or the settings made from it, cannot be used.
#[derive(Debug)]
pub(crate) enum Error {
    /// No place for the file could be named (only `--init` needs one).
    NoPlace(NoPlace),
    /// The file cannot be read.
    Unreadable {
        path: PathBuf,
        named: Named,
        error: io::Error,
    },
    /// The file is not UTF-8; `valid_up_to` is the offset of the first bad byte.
    NotUtf8 { path: PathBuf, valid_up_to: usize },
    /// The file is not JSON, or an object names a key twice; the error says the line and column.
    Json {
        path: PathBuf,
        error: serde_json::Error,
    },
    /// A key that `shape` does not list.
    UnknownKey {
        path: PathBuf,
        key: String,
        shape: &'static Shape,
    },
    /// A key `shape` needs is not there.
    MissingKey { path: PathBuf, key: String },
    /// A value of the wrong JSON type.
    WrongType {
        path: PathBuf,
        key: String,
        wanted: &'static str,
        found: &'static str,
    },
    /// A value of the right type that cannot be used.
    BadValue {
        path: PathBuf,
        key: String,
        why: &'static str,
    },
    /// An engine's `effort_budgets`, merged with the defaults, whose levels do not each take more than the one below.
    BadBudgets {
        path: PathBuf,
        key: String,
        error: NotIncreasing,
    },
    /// A rule of `permissions` that does not parse: `key` is its place (`permissions.allow[2]`), the error holds the rule
    /// as written and the column of the fault.
    BadRule {
        path: PathBuf,
        key: String,
        error: RuleError,
    },
    /// A glob of `permissions.frozen` that does not parse: `key` is its place (`permissions.frozen[1]`), the error holds
    /// the pattern as written and why the core refused it.
    BadFrozenGlob {
        path: PathBuf,
        key: String,
        error: FrozenGlobError,
    },
    /// An engine that the file does not list.
    UnknownEngine {
        path: PathBuf,
        name: String,
        known: Vec<Name>,
        pick: Pick,
    },
    /// `--engine` names an engine and there is no file to hold one.
    NoFile {
        place: Option<PathBuf>,
        engine: String,
    },
    /// `--init` found a file where it would write one.
    Exists { path: PathBuf },
    /// `--init` could not write the file.
    Write { path: PathBuf, error: io::Error },
    /// `$TONGS_ENDPOINT` is not UTF-8.
    EndpointNotUnicode,
    /// `$TONGS_REDUCED_MOTION` holds a value that is none of the words it accepts.
    BadReducedMotion { value: OsString },
    /// `$TONGS_ASK_BUDGET` holds a value that is none of the words it accepts.
    BadAskBudget { value: OsString },
    /// `$TONGS_KEYBOARD_PROBE` holds a value that is neither `off` nor a wait [`Bound::new`] takes.
    BadKeyboardProbe { value: OsString },
    /// `$TONGS_BROWSER_GPU` holds a value that is none of the words it accepts.
    BadBrowserGpu { value: OsString },
    /// `tongs config get`, `set` or `unset` could not do what it was asked.
    EditRefused(EditRefused),
}

/// Why `tongs config get|set|unset` did not read or change the file: each leaves the file as it was.
#[derive(Debug)]
pub(crate) enum EditRefused {
    /// The key is not one the command takes.
    Key {
        key: String,
        why: String,
        next: String,
    },
    /// The value cannot be written as the key's value.
    Value { key: String, why: &'static str },
    /// The key is not in the file, or the file is not there.
    NotSet {
        key: String,
        path: PathBuf,
        absent: bool,
    },
    /// The text of the file cannot be changed by a splice that keeps the rest as it is.
    Shape { path: PathBuf, why: &'static str },
    /// The change would leave a file the typed parser refuses.
    Result { key: String, error: String },
    /// The file is a symbolic link.
    Symlink { path: PathBuf },
}

impl Error {
    /// The exit code of this error.
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::EndpointNotUnicode
            | Self::EditRefused(EditRefused::Key { .. } | EditRefused::Value { .. }) => Exit::Usage,
            Self::Write { .. } => Exit::CantCreate,
            Self::NoPlace(_)
            | Self::Unreadable { .. }
            | Self::NotUtf8 { .. }
            | Self::Json { .. }
            | Self::UnknownKey { .. }
            | Self::MissingKey { .. }
            | Self::WrongType { .. }
            | Self::BadValue { .. }
            | Self::BadBudgets { .. }
            | Self::BadRule { .. }
            | Self::BadFrozenGlob { .. }
            | Self::UnknownEngine { .. }
            | Self::NoFile { .. }
            | Self::Exists { .. }
            | Self::EditRefused(_)
            | Self::BadReducedMotion { .. }
            | Self::BadAskBudget { .. }
            | Self::BadKeyboardProbe { .. }
            | Self::BadBrowserGpu { .. } => Exit::Config,
        }
    }
}

/// The refusal of a `$TONGS_KEYBOARD_PROBE` that is no setting.
fn bad_keyboard_probe(value: &OsStr) -> String {
    format!(
        "bad_keyboard_probe: ${KEYBOARD_PROBE_VAR} is {}, which is neither off nor a whole number of milliseconds from 1 to {} — use one of them, or unset it",
        escaped(value),
        Bound::MAX
    )
}

/// `value` between quotes, with a line break or a byte that is not text escaped, so a refusal stays one line.
#[expect(
    clippy::unnecessary_debug_formatting,
    reason = "the escapes are the point: the value is shown as it is, and never breaks the line"
)]
fn escaped(value: &OsStr) -> String {
    format!("{value:?}")
}

/// The refusal of a variable of the words of [`MOTION_WORDS`] that holds none of them: its code, the variable and what it held.
fn not_a_word(
    f: &mut fmt::Formatter<'_>,
    code: &str,
    variable: &str,
    value: &OsStr,
) -> fmt::Result {
    write!(
        f,
        "{code}: ${variable} is {}, which is not a word it accepts — use {MOTION_WORDS}, or unset it",
        escaped(value)
    )
}

/// A key as a refusal names it: the path in backticks, or the whole file for the empty path.
fn at(key: &str) -> String {
    if key.is_empty() {
        "the file".to_owned()
    } else {
        format!("`{key}`")
    }
}

/// The engines a refusal offers, or that there are none.
fn engines(known: &[Name]) -> String {
    if known.is_empty() {
        "the file has no engines: add one under `engines`".to_owned()
    } else {
        let names: Vec<&str> = known.iter().map(Name::as_str).collect();
        format!("the engines are {}", names.join(", "))
    }
}

impl fmt::Display for Error {
    /// `<name>: <what> — <next step>` (R3, design §12).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPlace(error) => fmt::Display::fmt(error, f),
            Self::Unreadable { path, named, error } => write!(
                f,
                "config_unreadable: cannot read {}: {error} — {}",
                path.display(),
                match named {
                    Named::Flag => "check the path given to --config".to_owned(),
                    Named::Variable => format!("check ${VARIABLE}, or unset it"),
                    Named::Platform => "check the file's permissions, or move it away".to_owned(),
                }
            ),
            Self::NotUtf8 { path, valid_up_to } => write!(
                f,
                "config_not_utf8: {} is not UTF-8 text (the first bad byte is at offset {valid_up_to}) — save the file as UTF-8",
                path.display()
            ),
            Self::Json { path, error } => write!(
                f,
                "config_bad_json: {} is not valid JSON: {error} — fix it there (a comment is a whole line that starts with `//`; there are no trailing commas)",
                path.display()
            ),
            Self::UnknownKey { path, key, shape } => write!(
                f,
                "config_unknown_key: {}: `{key}` is not a key of {} — its keys are {}; remove it or fix its spelling",
                path.display(),
                shape.of,
                shape.names().join(", ")
            ),
            Self::MissingKey { path, key } => write!(
                f,
                "config_missing_key: {}: `{key}` is required — add it",
                path.display()
            ),
            Self::WrongType {
                path,
                key,
                wanted,
                found,
            } => write!(
                f,
                "config_wrong_type: {}: {} must be {wanted}, and it is {found} — write it as {wanted}",
                path.display(),
                at(key)
            ),
            Self::BadValue { path, key, why } => write!(
                f,
                "config_bad_value: {}: {} {why} — change it",
                path.display(),
                at(key)
            ),
            Self::BadBudgets { path, key, error } => write!(
                f,
                "config_bad_budgets: {}: {} {error} — change it",
                path.display(),
                at(key)
            ),
            Self::BadRule { path, key, error } => write!(
                f,
                "config_bad_rule: {}: {} is not a rule — {error}",
                path.display(),
                at(key)
            ),
            Self::BadFrozenGlob { path, key, error } => write!(
                f,
                "config_bad_frozen_glob: {}: {} is not a glob pattern ({}: {}) — write a glob of paths relative to the work folder, for example `tests/**` (a `!` before one carves a path out)",
                path.display(),
                at(key),
                escaped(OsStr::new(error.pattern())),
                error.detail()
            ),
            Self::UnknownEngine {
                path,
                name,
                known,
                pick,
            } => match pick {
                Pick::Flag => write!(
                    f,
                    "unknown_engine: --engine {name} names no engine of {} — {}",
                    path.display(),
                    engines(known)
                ),
                Pick::Default => write!(
                    f,
                    "unknown_engine: `default` of {} names `{name}`, which is not under `engines` — {}",
                    path.display(),
                    engines(known)
                ),
            },
            Self::NoFile { place, engine } => match place {
                Some(place) => write!(
                    f,
                    "unknown_engine: --engine {engine} names no engine, and there is no config file at {} — write one with `tongs config --init`, or pass --config FILE",
                    place.display()
                ),
                None => write!(
                    f,
                    "unknown_engine: --engine {engine} names no engine, and there is no place to look for a config file — pass --config FILE"
                ),
            },
            Self::Exists { path } => write!(
                f,
                "config_exists: {} exists already, and `tongs config --init` never overwrites a file — edit it, or move it away and run --init again",
                path.display()
            ),
            Self::Write { path, error } => write!(
                f,
                "config_not_written: cannot write {}: {error} — check that its folder can be written",
                path.display()
            ),
            Self::EndpointNotUnicode => write!(
                f,
                "bad_endpoint: the value of ${ENDPOINT_VAR} is not valid UTF-8 — a URL is plain text"
            ),
            Self::BadReducedMotion { value } => {
                not_a_word(f, "bad_reduced_motion", REDUCED_MOTION_VAR, value)
            }
            Self::BadAskBudget { value } => not_a_word(f, "bad_ask_budget", ASK_BUDGET_VAR, value),
            Self::BadKeyboardProbe { value } => f.write_str(&bad_keyboard_probe(value)),
            Self::BadBrowserGpu { value } => {
                not_a_word(f, "bad_browser_gpu", BROWSER_GPU_VAR, value)
            }
            Self::EditRefused(refused) => fmt::Display::fmt(refused, f),
        }
    }
}

impl fmt::Display for EditRefused {
    /// `<name>: <what> — <next step>` (R3, design §12).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key { key, why, next } => write!(f, "config_edit_key: `{key}` {why} — {next}"),
            Self::Value { key, why } => write!(
                f,
                "config_edit_value: the value for `{key}` {why} — write one word, a number, or true or false"
            ),
            Self::NotSet {
                key,
                path,
                absent: true,
            } => write!(
                f,
                "config_edit_not_set: `{key}` is not set: {} is not there — nothing to remove",
                path.display()
            ),
            Self::NotSet {
                key,
                path,
                absent: false,
            } => write!(
                f,
                "config_edit_not_set: `{key}` is not set in {} — nothing to remove",
                path.display()
            ),
            Self::Shape { path, why } => write!(
                f,
                "config_edit_unsafe: {} cannot be changed by a splice that keeps the rest as it is: {why} — edit it by hand",
                path.display()
            ),
            Self::Result { key, error } => write!(
                f,
                "config_edit_refused: this change of `{key}` would leave a file tongs refuses: {error} — nothing was written"
            ),
            Self::Symlink { path } => write!(
                f,
                "config_edit_symlink: {} is a symbolic link, and a change would replace the link and not the file it points to — change that file, or name it with --config",
                path.display()
            ),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests;
