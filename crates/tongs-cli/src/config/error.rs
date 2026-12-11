//! Why the config file could not be found, read or used, as one enum (R3): each variant knows the line a person reads
//! and the exit code a script reads. None quotes a value from the file but [`Error::BadRule`], which shows the rule
//! (escaped, cut to one line) and the column of its fault; a key is named by its path (`engines.zai.endpoint`).

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::PathBuf;

use tongs_core::tools::RuleError;

use super::file::{Name, Shape};
use super::path::{Named, NoPlace, VARIABLE};
use super::resolve::{ENDPOINT_VAR, MOTION_WORDS, Pick, REDUCED_MOTION_VAR};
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
    /// A rule of `permissions` that does not parse: `key` is its place (`permissions.allow[2]`), the error holds the rule
    /// as written and the column of the fault.
    BadRule {
        path: PathBuf,
        key: String,
        error: RuleError,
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
}

impl Error {
    /// The exit code of this error.
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::EndpointNotUnicode => Exit::Usage,
            Self::Write { .. } => Exit::CantCreate,
            Self::NoPlace(_)
            | Self::Unreadable { .. }
            | Self::NotUtf8 { .. }
            | Self::Json { .. }
            | Self::UnknownKey { .. }
            | Self::MissingKey { .. }
            | Self::WrongType { .. }
            | Self::BadValue { .. }
            | Self::BadRule { .. }
            | Self::UnknownEngine { .. }
            | Self::NoFile { .. }
            | Self::Exists { .. }
            | Self::BadReducedMotion { .. } => Exit::Config,
        }
    }
}

/// `value` between quotes, with a line break or a byte that is not text escaped, so a refusal stays one line.
#[expect(
    clippy::unnecessary_debug_formatting,
    reason = "the escapes are the point: the value is shown as it is, and never breaks the line"
)]
fn escaped(value: &OsStr) -> String {
    format!("{value:?}")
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
            Self::BadRule { path, key, error } => write!(
                f,
                "config_bad_rule: {}: {} is not a rule — {error}",
                path.display(),
                at(key)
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
            Self::BadReducedMotion { value } => write!(
                f,
                "bad_reduced_motion: ${REDUCED_MOTION_VAR} is {}, which is not a word it accepts — use {MOTION_WORDS}, or unset it",
                escaped(value)
            ),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests;
