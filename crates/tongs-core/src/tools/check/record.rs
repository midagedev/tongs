//! The record of a check, written beside the call in the journal, and the question a later feature asks of it: the last
//! check of a file, and whether the file has changed since.

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

use crate::hex::hex_type;

hex_type!(
    /// The SHA-256 of a file's bytes as a check read them: what tells a later reader that the file is still the one that
    /// was checked.
    ContentDigest,
    32,
    "content digest"
);

impl ContentDigest {
    /// The SHA-256 of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash = [0u8; 32];
        for (slot, byte) in hash.iter_mut().zip(digest(&SHA256, bytes).as_ref()) {
            *slot = *byte;
        }
        Self::from_bytes(hash)
    }
}

/// Who judged the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    /// The built-in scan of brackets, strings and comments.
    Scan,
    /// tongs's own JSON reader.
    Json,
    /// A parser: the label of its row, for example `node --check`.
    Parser(String),
}

impl By {
    /// What a note calls it.
    pub(crate) fn words(&self) -> &str {
        match self {
            Self::Scan => "balance scan",
            Self::Json => "json",
            Self::Parser(label) => label,
        }
    }

    /// Whether a real parser read the file: a clean verdict from one is worth saying.
    pub(crate) const fn parsed(&self) -> bool {
        match self {
            Self::Scan => false,
            Self::Json | Self::Parser(_) => true,
        }
    }
}

/// What the check concluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Concluded {
    /// Nothing wrong, as far as it can say.
    Clean,
    /// Findings.
    Found,
    /// It could not say.
    Unsure,
}

/// Why a parser that was due did not give a verdict: the built-in scan spoke for the file instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipWhy {
    /// The program is not on this machine.
    Absent,
    /// It did not finish in time and was ended.
    TimedOut,
    /// The call was cancelled while it ran.
    Cancelled,
    /// It could not be started or run (a failed spawn, a signal, an unwritable temp file).
    Failed,
    /// It failed in words the row's dialect does not read.
    NotUnderstood,
    /// The sandbox the session asked for cannot run it.
    SandboxRefused,
    /// Its verdict depends on how the file is loaded (module syntax in a plain script, a name declared in two scripts).
    Context,
    /// The page's scripts needed a temp folder to be written to and the session has none.
    NoTemp,
}

/// A parser that was due and did not speak.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    /// The program.
    pub program: String,
    /// Why.
    pub why: SkipWhy,
}

/// One check, as the journal keeps it with the call that caused it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckRecord {
    /// The file, as the result shows it.
    pub path: String,
    /// Who judged.
    pub by: By,
    /// What it concluded.
    pub concluded: Concluded,
    /// How many findings the file has open after it.
    pub open: u32,
    /// How many of them were new.
    pub new: u32,
    /// The parser that was due and did not speak, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Skipped>,
    /// The digest of the content that was checked.
    pub digest: ContentDigest,
}

/// The last check of a file, and whether the file is still what it checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastCheck<'a> {
    /// The check.
    pub record: &'a CheckRecord,
    /// Whether the file's content now is not the content that was checked: something changed it since (a shell command,
    /// a person), or a later write was not checked.
    pub stale: bool,
}

/// The last check of `path` among `records` (in the order they were written) and whether it is stale against the file's
/// digest now. `None` when no record names the path.
#[must_use]
pub fn last_check<'a>(
    records: &'a [CheckRecord],
    path: &str,
    now: ContentDigest,
) -> Option<LastCheck<'a>> {
    let record = records.iter().rev().find(|record| record.path == path)?;
    Some(LastCheck {
        stale: record.digest != now,
        record,
    })
}
