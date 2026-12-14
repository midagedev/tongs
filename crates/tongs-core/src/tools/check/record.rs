use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

use crate::hex::hex_type;

hex_type!(ContentDigest, 32, "content digest");

impl ContentDigest {
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash = [0u8; 32];
        for (slot, byte) in hash.iter_mut().zip(digest(&SHA256, bytes).as_ref()) {
            *slot = *byte;
        }
        Self::from_bytes(hash)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    Scan,
    Json,
    Parser(String),
}

impl By {
    pub(crate) fn words(&self) -> &str {
        match self {
            Self::Scan => "balance scan",
            Self::Json => "json",
            Self::Parser(label) => label,
        }
    }

    pub(crate) const fn parsed(&self) -> bool {
        match self {
            Self::Scan => false,
            Self::Json | Self::Parser(_) => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Concluded {
    Clean,
    Found,
    Unsure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipWhy {
    Absent,
    TimedOut,
    Cancelled,
    Failed,
    NotUnderstood,
    SandboxRefused,
    Context,
    NoTemp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub program: String,
    pub why: SkipWhy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckRecord {
    pub path: String,
    pub by: By,
    pub concluded: Concluded,
    pub open: u32,
    pub new: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Skipped>,
    pub digest: ContentDigest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastCheck<'a> {
    pub record: &'a CheckRecord,
    pub stale: bool,
}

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
