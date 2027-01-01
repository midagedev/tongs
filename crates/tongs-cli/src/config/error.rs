use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::PathBuf;

use tongs_core::tools::{FrozenGlobError, RuleError};

use super::file::{Name, Shape};
use super::keyboard_probe::Bound;
use super::path::{Named, NoPlace, VARIABLE};
use super::resolve::{
    ASK_BUDGET_VAR, ENDPOINT_VAR, KEYBOARD_PROBE_VAR, MOTION_WORDS, Pick, REDUCED_MOTION_VAR,
};
use crate::effort::NotIncreasing;
use crate::exit::Exit;

#[derive(Debug)]
pub(crate) enum Error {
    NoPlace(NoPlace),
    Unreadable {
        path: PathBuf,
        named: Named,
        error: io::Error,
    },
    NotUtf8 {
        path: PathBuf,
        valid_up_to: usize,
    },
    Json {
        path: PathBuf,
        error: serde_json::Error,
    },
    UnknownKey {
        path: PathBuf,
        key: String,
        shape: &'static Shape,
    },
    MissingKey {
        path: PathBuf,
        key: String,
    },
    WrongType {
        path: PathBuf,
        key: String,
        wanted: &'static str,
        found: &'static str,
    },
    BadValue {
        path: PathBuf,
        key: String,
        why: &'static str,
    },
    BadBudgets {
        path: PathBuf,
        key: String,
        error: NotIncreasing,
    },
    BadRule {
        path: PathBuf,
        key: String,
        error: RuleError,
    },
    BadFrozenGlob {
        path: PathBuf,
        key: String,
        error: FrozenGlobError,
    },
    UnknownEngine {
        path: PathBuf,
        name: String,
        known: Vec<Name>,
        pick: Pick,
    },
    NoFile {
        place: Option<PathBuf>,
        engine: String,
    },
    Exists {
        path: PathBuf,
    },
    NoFolderFile {
        path: PathBuf,
        why: Option<String>,
    },
    Write {
        path: PathBuf,
        error: io::Error,
    },
    EndpointNotUnicode,
    BadReducedMotion {
        value: OsString,
    },
    BadAskBudget {
        value: OsString,
    },
    BadKeyboardProbe {
        value: OsString,
    },
    EditRefused(EditRefused),
}

#[derive(Debug)]
pub(crate) enum EditRefused {
    Key {
        key: String,
        why: String,
        next: String,
    },
    Value {
        key: String,
        why: &'static str,
    },
    NotSet {
        key: String,
        path: PathBuf,
        absent: bool,
    },
    Shape {
        path: PathBuf,
        why: &'static str,
    },
    Result {
        key: String,
        error: String,
    },
    Symlink {
        path: PathBuf,
    },
    InTheWay {
        path: PathBuf,
        why: String,
    },
}

impl Error {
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
            | Self::NoFolderFile { .. }
            | Self::EditRefused(_)
            | Self::BadReducedMotion { .. }
            | Self::BadAskBudget { .. }
            | Self::BadKeyboardProbe { .. } => Exit::Config,
        }
    }
}

fn bad_keyboard_probe(value: &OsStr) -> String {
    format!(
        "bad_keyboard_probe: ${KEYBOARD_PROBE_VAR} is {}, which is neither off nor a whole number of milliseconds from 1 to {} — use one of them, or unset it",
        escaped(value),
        Bound::MAX
    )
}

#[expect(
    clippy::unnecessary_debug_formatting,
    reason = "the escapes are the point: the value is shown as it is, and never breaks the line"
)]
fn escaped(value: &OsStr) -> String {
    format!("{value:?}")
}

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

fn at(key: &str) -> String {
    if key.is_empty() {
        "the file".to_owned()
    } else {
        format!("`{key}`")
    }
}

fn engines(known: &[Name]) -> String {
    if known.is_empty() {
        "the file has no engines: add one under `engines`".to_owned()
    } else {
        let names: Vec<&str> = known.iter().map(Name::as_str).collect();
        format!("the engines are {}", names.join(", "))
    }
}

impl fmt::Display for Error {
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
            Self::NoFolderFile { path, why: None } => write!(
                f,
                "no_folder_config: there is no {} to trust or untrust — run the command in the folder that holds it",
                path.display()
            ),
            Self::NoFolderFile {
                path,
                why: Some(why),
            } => write!(
                f,
                "folder_config_unreadable: {} cannot be trusted: {why} — fix the file, then run the command again",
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
            Self::EditRefused(refused) => fmt::Display::fmt(refused, f),
        }
    }
}

impl fmt::Display for EditRefused {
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
            Self::InTheWay { path, why } => write!(
                f,
                "config_edit_blocked: {} is what a change is written to first, and it cannot be used: {why} — nothing was changed; try again, and if no other tongs runs, remove that file",
                path.display()
            ),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests;
