//! Append-only JSONL ledger records for `DuoDiscover` fidelity tracking (`arXiv:2610.17184`).
//!
//! Pure serialization and parsing over `&str` / `std::io::Write` with no direct filesystem I/O (R18, R19): hosts and
//! CLI wrappers own the file handles while `tongs-core` owns the schema and deterministic replay.

use serde::{Deserialize, Serialize};

use super::{
    AmdahlShare, EvalOutcome, FidelityError, FidelityTracker, SnapshotHash, TargetId, YardstickId,
    YardstickKind,
};
use crate::units::{Millis, UnixMillis};

/// One append-only JSONL record in a discovery fidelity ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    /// A worker declared an optimization target with its estimated Amdahl share `w_T`.
    TargetDeclared {
        /// Timestamp of the declaration.
        at: UnixMillis,
        /// Target identifier.
        target: TargetId,
        /// Estimated share of true score affected by `target` (`0 <= w < 1`).
        share: AmdahlShare,
        /// Human-readable description of the code region.
        description: String,
    },
    /// A worker registered a fast yardstick for a declared target.
    YardstickRegistered {
        /// Timestamp of registration.
        at: UnixMillis,
        /// Yardstick identifier.
        yardstick: YardstickId,
        /// Target this yardstick evaluates.
        target: TargetId,
        /// Family of proxy evaluator (determines kind-switching on significantly negative tau).
        yardstick_kind: YardstickKind,
        /// Initial measured runtime of one yardstick evaluation.
        cost_ms: Millis,
    },
    /// One true evaluation `f(x)` completed for a content-hashed snapshot.
    TrueEval {
        /// Timestamp of completion.
        at: UnixMillis,
        /// Content hash of the evaluated snapshot.
        snapshot: SnapshotHash,
        /// True evaluation outcome (`scored` or `failed`).
        outcome: EvalOutcome,
        /// Wall-clock duration `c_f` of this true evaluation.
        cost_ms: Millis,
    },
    /// One yardstick evaluation `g_T(x)` completed for a content-hashed snapshot.
    YardstickEval {
        /// Timestamp of completion.
        at: UnixMillis,
        /// Yardstick that scored the snapshot.
        yardstick: YardstickId,
        /// Content hash of the evaluated snapshot.
        snapshot: SnapshotHash,
        /// Yardstick outcome (`scored` or `failed`).
        outcome: EvalOutcome,
        /// Wall-clock duration `c_g` of this yardstick evaluation.
        cost_ms: Millis,
    },
}

impl Record {
    /// Serializes this record to a single JSON line without a trailing newline.
    ///
    /// # Errors
    ///
    /// [`FidelityError::LedgerEncode`] if serialization fails.
    pub fn to_json_line(&self) -> Result<String, FidelityError> {
        serde_json::to_string(self).map_err(|error| FidelityError::LedgerEncode {
            detail: error.to_string(),
        })
    }

    /// Parses one JSON line into a validated [`Record`].
    ///
    /// # Errors
    ///
    /// [`FidelityError::LedgerParse`] when the line is malformed JSON or violates a field invariant (such as a
    /// non-positive score or an out-of-range Amdahl share).
    pub fn from_json_line(line: &str, line_number: usize) -> Result<Self, FidelityError> {
        serde_json::from_str(line).map_err(|error| FidelityError::LedgerParse {
            line: line_number,
            detail: error.to_string(),
        })
    }
}

/// Replays every non-blank JSONL line in `text` into a fresh [`FidelityTracker`].
///
/// # Errors
///
/// [`FidelityError::LedgerParse`] for malformed lines, or any domain error returned by [`FidelityTracker::apply`].
pub fn replay_jsonl(text: &str) -> Result<FidelityTracker, FidelityError> {
    let mut tracker = FidelityTracker::new();
    for (index, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let record = Record::from_json_line(trimmed, index.saturating_add(1))?;
        tracker.apply(record)?;
    }
    Ok(tracker)
}
