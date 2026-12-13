//! Yardstick fidelity testing and statistical candidate selection (`arXiv:2610.17184`, `DuoDiscover`).
//!
//! When a true evaluation `f` takes minutes to hours, autonomous coding agents co-discover a focused optimization
//! target `T` (with estimated Amdahl share `w_T`) alongside a cheap proxy evaluator called a **yardstick** `g_T`.
//! Because hill-climbing an untested proxy invites reward hacking and yardsticks drift as code evolves, this module
//! implements `DuoDiscover`'s continuous fidelity gate (Appendix A.1) and Student-t lower-confidence-bound candidate
//! selector (§3):
//!
//! - **Self-measured noise floor** ([`NoiseEstimate`]): pools residuals of `ln(f)` across snapshots evaluated more
//!   than once, taking the 95 % upper confidence bound via chi-squared with a minimum 1 % separation floor.
//! - **Restricted Kendall's tau + one-sided permutation tests** ([`YardstickStatus`]): evaluates rank correlation
//!   only on noise-resolved pairs (excluding yardstick ties), with exact Heap enumeration for `n <= 7` and
//!   deterministic Monte Carlo sampling for `n > 7`. Invalidates drifting yardsticks and flags significantly negative
//!   correlations so workers switch [`YardstickKind`] immediately.
//! - **Student-t lower confidence bound selection** ([`CandidateBound`]): ranks final candidates by 95 % lower
//!   confidence bound over repeated true evaluations and reports their median rather than a lucky single peak.
//! - **Pure & deterministic** (R1, R2, R18, R40, R42): zero `unsafe`, zero panics, zero external dependencies,
//!   deterministic `BTreeMap` iteration, and pure JSONL ledger replay ([`ledger`]).

pub mod ledger;
mod stats;

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

use self::ledger::Record;
use crate::sort;
use crate::units::Millis;

/// Maximum byte length of a target, yardstick, or snapshot identifier.
// PIN(2026-12-14): design value [d]; 128 bytes fits SHA-256 hex digests (64 B) and descriptive slugs while bounding ledger
// lines against unbounded memory growth.
const ID_MAX_BYTES: usize = 128;

/// Default minimum distinct noise-resolved states to validate or invalidate a yardstick (`m = 6`).
// PIN(2026-12-14): benchmark default from DuoDiscover [r: arXiv:2610.17184, Appendix A.1].
pub const DEFAULT_MIN_RESOLVED_STATES: usize = 6;

/// Reduced state threshold for long-evaluation case studies (`m = 2`).
// PIN(2026-12-14): case-study floor from DuoDiscover [r: arXiv:2610.17184, Appendix D].
pub const CASE_STUDY_MIN_RESOLVED_STATES: usize = 2;

/// Default minimum restricted Kendall's tau required to validate a yardstick (`tau_min = 0.5`).
// PIN(2026-12-14): correlation floor from DuoDiscover [r: arXiv:2610.17184, §2.4 & Appendix A.1].
pub const DEFAULT_TAU_MIN: f64 = 0.5;

/// Default one-sided significance level for permutation tests (`alpha = 0.05`).
// PIN(2026-12-14): significance level from DuoDiscover [r: arXiv:2610.17184, Appendix A.1 & F.5].
pub const DEFAULT_ALPHA: f64 = 0.05;

/// Default minimum relative score separation so sub-percent timing jitter never counts as resolved (`1 %`).
// PIN(2026-12-14): minimum separation floor from DuoDiscover [r: arXiv:2610.17184, Appendix A.1].
pub const DEFAULT_MIN_SEPARATION: f64 = 0.01;

/// Default deterministic Monte Carlo permutation sample count when `n > 7`.
// PIN(2026-12-14): design value [d]; 2,000 samples gives p-value resolution 0.0005 (100x finer than alpha = 0.05) in
// sub-millisecond time.
pub const DEFAULT_MC_PERMUTATIONS: usize = 2_000;

/// Default deterministic `SplitMix64` seed for Monte Carlo permutations.
// PIN(2026-12-14): design value [d]; fixed odd constant for deterministic replay across runs (R42).
pub const DEFAULT_SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Why a fidelity value, policy, or ledger transition was refused (R3).
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum FidelityError {
    /// An identifier was empty, too long, or held control characters.
    #[error(
        "invalid_id: {kind} is empty, longer than {ID_MAX_BYTES} bytes, or contains control characters — pass a short printable identifier"
    )]
    InvalidId {
        /// Which identifier failed (`target`, `yardstick`, or `snapshot`).
        kind: &'static str,
    },
    /// A score was non-finite or not strictly positive (logarithmic residuals require `score > 0`).
    #[error(
        "invalid_score: score must be finite and strictly positive (got {value}) — pass a positive scalar or EvalOutcome::Failed"
    )]
    InvalidScore {
        /// String representation of the rejected value.
        value: String,
    },
    /// An Amdahl share lay outside `[0, 1)`.
    #[error(
        "invalid_amdahl_share: share must be finite and in [0.0, 1.0) (got {value}) — pass a fraction strictly below 1.0"
    )]
    InvalidAmdahlShare {
        /// String representation of the rejected value.
        value: String,
    },
    /// A fidelity policy carried out-of-range thresholds.
    #[error("invalid_policy: {detail} — adjust FidelityPolicy thresholds into valid bounds")]
    InvalidPolicy {
        /// Which invariant failed.
        detail: String,
    },
    /// A yardstick referenced a target that has not been declared.
    #[error(
        "unknown_target: target `{target}` is not declared — declare the target before registering a yardstick for it"
    )]
    UnknownTarget {
        /// Missing target identifier.
        target: String,
    },
    /// An operation referenced a yardstick that has not been registered.
    #[error(
        "unknown_yardstick: yardstick `{yardstick}` is not registered — register the yardstick before recording or checking it"
    )]
    UnknownYardstick {
        /// Missing yardstick identifier.
        yardstick: String,
    },
    /// Serializing a ledger record failed.
    #[error("ledger_encode: could not encode ledger record: {detail} — check record values")]
    LedgerEncode {
        /// Underlying JSON error.
        detail: String,
    },
    /// Parsing a JSONL ledger line failed.
    #[error(
        "ledger_parse: line {line} is not a valid ledger record: {detail} — fix or remove the malformed line"
    )]
    LedgerParse {
        /// 1-based line number.
        line: usize,
        /// Underlying parse error.
        detail: String,
    },
}

/// Validates a non-empty printable identifier within [`ID_MAX_BYTES`].
fn validate_id(kind: &'static str, value: &str) -> Result<String, FidelityError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > ID_MAX_BYTES
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(FidelityError::InvalidId { kind });
    }
    Ok(trimmed.to_owned())
}

/// Defines a validated identifier newtype with `Display`, `AsRef<str>`, and validating `Deserialize` (R8).
macro_rules! validated_id {
    ($(#[$doc:meta])* $name:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Validates and constructs an identifier.
            ///
            /// # Errors
            ///
            /// [`FidelityError::InvalidId`] when empty, longer than 128 bytes, or containing control characters.
            pub fn new(value: &str) -> Result<Self, FidelityError> {
                validate_id($kind, value).map(Self)
            }

            /// The identifier as a string slice.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer)?;
                Self::new(&raw).map_err(serde::de::Error::custom)
            }
        }
    };
}

validated_id!(
    /// Identifier of an optimization target (a focused region of code).
    TargetId,
    "target"
);
validated_id!(
    /// Identifier of a per-target cheap proxy evaluator (yardstick).
    YardstickId,
    "yardstick"
);
validated_id!(
    /// Content hash identifying a program snapshot across repeated evaluations.
    SnapshotHash,
    "snapshot"
);

/// A strictly positive finite scalar score (`f(x) > 0` or `g_T(x) > 0`, higher is better) (R8).
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(transparent)]
pub struct PositiveScore(f64);

impl PositiveScore {
    /// Constructs a validated positive finite score.
    ///
    /// # Errors
    ///
    /// [`FidelityError::InvalidScore`] when `value` is `NaN`, infinite, zero, or negative.
    pub fn new(value: f64) -> Result<Self, FidelityError> {
        if !value.is_finite() || value <= 0.0 {
            return Err(FidelityError::InvalidScore {
                value: value.to_string(),
            });
        }
        Ok(Self(value))
    }

    /// The underlying strictly positive finite value.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl PartialEq for PositiveScore {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0) == Ordering::Equal
    }
}

impl Eq for PositiveScore {}

impl PartialOrd for PositiveScore {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PositiveScore {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl<'de> Deserialize<'de> for PositiveScore {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = f64::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// Estimated share `w_T` of the true score attributable to a target (`0.0 <= w_T < 1.0`) (R8).
///
/// By Amdahl's law (`arXiv:2610.17184`, §2.2), optimizing `T` alone cannot improve the overall score by more than
/// `1 / (1 - w_T)`.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(transparent)]
pub struct AmdahlShare(f64);

impl AmdahlShare {
    /// Constructs a validated Amdahl share in `[0.0, 1.0)`.
    ///
    /// # Errors
    ///
    /// [`FidelityError::InvalidAmdahlShare`] when non-finite, negative, or `>= 1.0`.
    pub fn new(share: f64) -> Result<Self, FidelityError> {
        if !share.is_finite() || !(0.0..1.0).contains(&share) {
            return Err(FidelityError::InvalidAmdahlShare {
                value: share.to_string(),
            });
        }
        Ok(Self(share))
    }

    /// The share in `[0.0, 1.0)`.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }

    /// Theoretical maximum whole-task speedup factor `1 / (1 - w_T)` if this target became infinitely fast.
    #[must_use]
    pub fn max_speedup(self) -> f64 {
        1.0 / (1.0 - self.0)
    }
}

impl PartialEq for AmdahlShare {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0) == Ordering::Equal
    }
}

impl Eq for AmdahlShare {}

impl<'de> Deserialize<'de> for AmdahlShare {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = f64::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// The four yardstick families observed in `DuoDiscover` (`arXiv:2610.17184`, Table 15).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YardstickKind {
    /// Smaller or lower-precision inputs exercising the target.
    ReducedInputs,
    /// Microbenchmark isolating a profiled hot loop.
    ProfilingHarness,
    /// Filtered subset of correctness tests timed on the changed code.
    FilteredTestSubsuite,
    /// Static cost model (instruction, byte-traffic, or analytical latency model).
    StaticCostModel,
}

/// Outcome of a true or yardstick evaluation: a positive score or a correctness failure (`bottom`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "score", rename_all = "snake_case")]
pub enum EvalOutcome {
    /// Passed correctness checks with a strictly positive score (higher is better).
    Scored(PositiveScore),
    /// Failed a correctness check or crashed (`bottom`).
    Failed,
}

/// Self-measured relative evaluation noise (`arXiv:2610.17184`, Appendix A.1) (R40).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoiseEstimate {
    /// No snapshot has been evaluated twice yet; no yardstick can be validated.
    Unmeasured,
    /// Relative noise measured from repeated true evaluations of content-hashed snapshots.
    Measured {
        /// 95 % upper confidence bound on the log-residual standard deviation (`sigma_hat`).
        sigma_hat: f64,
        /// Pair separation threshold `max(2 * sigma_hat, min_separation)`.
        effective_separation: f64,
        /// Pooled degrees of freedom across repeated snapshots.
        df: usize,
        /// Number of distinct snapshots evaluated at least twice.
        repeated_snapshots: usize,
    },
}

/// Why a yardstick has not yet settled into [`YardstickStatus::Validated`] or [`YardstickStatus::Invalidated`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UntestedReason {
    /// No snapshot has been evaluated twice yet, so evaluation noise is unknown.
    NoiseUnmeasured,
    /// Fewer than `min_resolved_states` distinct states differ beyond the noise floor.
    TooFewResolvedStates {
        /// Resolved states observed so far.
        have: usize,
        /// Minimum resolved states required by policy.
        need: usize,
    },
    /// Every noise-resolved pair was tied under the yardstick.
    NoUntiedResolvedPairs,
}

/// Why a yardstick was invalidated (`arXiv:2610.17184`, Appendix A.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidationCause {
    /// Evidence threshold was met, but tau fell below `tau_min` or failed significance (`p_pos > alpha`).
    LowCorrelation,
    /// Correlation is significantly negative (`tau < 0` and `p_neg <= alpha`): worker must switch [`YardstickKind`].
    SignificantlyNegative,
}

/// Explicit fidelity lifecycle state of a yardstick (`arXiv:2610.17184`, §2.4 & Appendix A.1) (R40).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum YardstickStatus {
    /// Evidence is not yet sufficient to validate or invalidate; the worker may continue climbing.
    Untested {
        /// Actionable gap describing what evidence would settle the yardstick.
        reason: UntestedReason,
        /// Distinct states in noise-resolved pairs so far.
        resolved_states: usize,
        /// Total noise-resolved pairs so far.
        resolved_pairs: usize,
        /// Preliminary Kendall's tau when untied pairs exist.
        tau: Option<f64>,
    },
    /// Passed noise, sample-size, `tau >= tau_min`, and one-sided permutation significance `p_pos <= alpha`.
    Validated {
        /// Restricted Kendall's tau over noise-resolved pairs.
        tau: f64,
        /// One-sided permutation p-value (`P(tau_perm >= tau)`).
        p_value: f64,
        /// Distinct noise-resolved states backing this verdict.
        resolved_states: usize,
        /// Total noise-resolved pairs backing this verdict.
        resolved_pairs: usize,
    },
    /// Failed fidelity; orchestrator stops spending true evaluations on climbs under this yardstick.
    Invalidated {
        /// Restricted Kendall's tau over noise-resolved pairs.
        tau: f64,
        /// Relevant one-sided permutation p-value (`p_neg` for `SignificantlyNegative`, else `p_pos`).
        p_value: f64,
        /// Distinct noise-resolved states backing this verdict.
        resolved_states: usize,
        /// Total noise-resolved pairs backing this verdict.
        resolved_pairs: usize,
        /// Whether correlation merely drifted/failed or inverted negatively.
        cause: InvalidationCause,
    },
}

impl YardstickStatus {
    /// Returns `true` when the yardstick must be rebuilt with a different [`YardstickKind`] at once.
    #[must_use]
    pub const fn must_switch_kind(&self) -> bool {
        matches!(
            self,
            Self::Invalidated {
                cause: InvalidationCause::SignificantlyNegative,
                ..
            }
        )
    }
}

/// How permutation significance is enforced once `min_resolved_states` is reached (R40).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SignificanceGate {
    /// Always require one-sided permutation `p <= alpha` (standard Appendix A.1 benchmark mode, `m >= 6`).
    Permutation {
        /// One-sided significance level (`alpha = 0.05`).
        alpha: f64,
    },
    /// For long-evaluation case studies (`m = 2`, Appendix D): while `1 / n! > alpha` (e.g. `n = 2` or `3`),
    /// validate on `tau >= tau_min`; once `1 / n! <= alpha` (`n >= 4` at `alpha = 0.05`), enforce full permutation
    /// significance `p <= alpha`.
    AdaptivePermutation {
        /// One-sided significance level once `n!` is large enough (`alpha = 0.05`).
        alpha: f64,
    },
}

impl SignificanceGate {
    /// Returns the underlying `alpha` threshold.
    #[must_use]
    pub const fn alpha(self) -> f64 {
        match self {
            Self::Permutation { alpha } | Self::AdaptivePermutation { alpha } => alpha,
        }
    }

    /// Whether the permutation p-value can mathematically reject at `alpha` for `n` states under this gate.
    fn enforces_p_value(self, n: usize) -> bool {
        match self {
            Self::Permutation { .. } => true,
            Self::AdaptivePermutation { alpha } => min_exact_p(n) <= alpha,
        }
    }
}

/// Smallest attainable one-sided exact permutation p-value `1 / n!` for `n` states.
///
/// Divides down from `1.0` and exits once `p` underflows to `0.0` (by `n = 171`), avoiding factorial overflow while
/// remaining exact for any positive `alpha`.
fn min_exact_p(n: usize) -> f64 {
    let mut p = 1.0_f64;
    for k in 2..=n {
        let Ok(k_u32) = u32::try_from(k) else {
            return 0.0;
        };
        p /= f64::from(k_u32);
        if p == 0.0 {
            break;
        }
    }
    p
}

/// Thresholds controlling the fidelity test (`arXiv:2610.17184`, Appendix A.1 & Appendix D).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FidelityPolicy {
    /// Minimum distinct noise-resolved states required (`m = 6` for benchmarks, `m = 2` for long-eval case studies).
    pub min_resolved_states: usize,
    /// Minimum restricted Kendall's tau to validate (`tau_min = 0.5`).
    pub tau_min: f64,
    /// Statistical significance rule for permutation testing.
    pub significance: SignificanceGate,
    /// Minimum relative pair separation floor (`0.01` = 1 %).
    pub min_separation: f64,
    /// Number of deterministic Monte Carlo permutations used when `n > 7`.
    pub mc_permutations: usize,
    /// Deterministic seed for Monte Carlo permutations.
    pub seed: u64,
}

impl Default for FidelityPolicy {
    fn default() -> Self {
        Self {
            min_resolved_states: DEFAULT_MIN_RESOLVED_STATES,
            tau_min: DEFAULT_TAU_MIN,
            significance: SignificanceGate::Permutation {
                alpha: DEFAULT_ALPHA,
            },
            min_separation: DEFAULT_MIN_SEPARATION,
            mc_permutations: DEFAULT_MC_PERMUTATIONS,
            seed: DEFAULT_SEED,
        }
    }
}

impl FidelityPolicy {
    /// Policy matching `DuoDiscover`'s long-evaluation case studies (`m = 2`, adaptive permutation gate, Appendix D).
    #[must_use]
    pub fn case_study() -> Self {
        Self {
            min_resolved_states: CASE_STUDY_MIN_RESOLVED_STATES,
            significance: SignificanceGate::AdaptivePermutation {
                alpha: DEFAULT_ALPHA,
            },
            ..Self::default()
        }
    }

    /// Checks that all policy bounds are well-formed.
    ///
    /// # Errors
    ///
    /// [`FidelityError::InvalidPolicy`] when any threshold is out of range.
    pub fn validate(&self) -> Result<(), FidelityError> {
        if self.min_resolved_states < 2 {
            return Err(FidelityError::InvalidPolicy {
                detail: "min_resolved_states must be at least 2".to_owned(),
            });
        }
        if !self.tau_min.is_finite() || self.tau_min <= 0.0 || self.tau_min > 1.0 {
            return Err(FidelityError::InvalidPolicy {
                detail: "tau_min must be finite and in (0.0, 1.0]".to_owned(),
            });
        }
        let alpha = self.significance.alpha();
        if !alpha.is_finite() || alpha <= 0.0 || alpha >= 1.0 {
            return Err(FidelityError::InvalidPolicy {
                detail: "alpha must be finite and in (0.0, 1.0)".to_owned(),
            });
        }
        if !self.min_separation.is_finite() || self.min_separation < 0.0 {
            return Err(FidelityError::InvalidPolicy {
                detail: "min_separation must be finite and non-negative".to_owned(),
            });
        }
        if self.mc_permutations == 0 {
            return Err(FidelityError::InvalidPolicy {
                detail: "mc_permutations must be at least 1".to_owned(),
            });
        }
        Ok(())
    }
}

/// Full fidelity report for one yardstick at the current point in the run.
#[derive(Clone, Debug, PartialEq)]
pub struct YardstickReport {
    /// Yardstick identifier.
    pub yardstick: YardstickId,
    /// Target identifier.
    pub target: TargetId,
    /// Yardstick family.
    pub kind: YardstickKind,
    /// Theoretical Amdahl speedup ceiling `1 / (1 - w_T)` for this target.
    pub amdahl_ceiling: f64,
    /// Speed ratio `r = c_f / c_g` (median true-eval time divided by median yardstick time), when both are positive.
    pub speed_ratio: Option<f64>,
    /// Number of snapshots scored cleanly by both `f` and this yardstick.
    pub shared_states: usize,
    /// Current fidelity lifecycle status.
    pub status: YardstickStatus,
}

/// Statistical confidence summary for one candidate's positive true evaluations (R40).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CandidateConfidence {
    /// Only one positive true evaluation exists, so sample standard deviation and LCB are undefined.
    SingleSample,
    /// Two or more positive true evaluations yield a sample standard deviation and one-sided 95 % Student-t LCB.
    StudentT95 {
        /// Sample standard deviation across positive true evaluations.
        std_dev: f64,
        /// One-sided 95 % Student-t lower confidence bound.
        lower_confidence_bound: f64,
    },
}

impl CandidateConfidence {
    /// Returns the one-sided 95 % Student-t lower confidence bound when at least two samples exist.
    #[must_use]
    pub const fn lower_confidence_bound(self) -> Option<f64> {
        match self {
            Self::SingleSample => None,
            Self::StudentT95 {
                lower_confidence_bound,
                ..
            } => Some(lower_confidence_bound),
        }
    }

    /// Returns the sample standard deviation when at least two samples exist.
    #[must_use]
    pub const fn std_dev(self) -> Option<f64> {
        match self {
            Self::SingleSample => None,
            Self::StudentT95 { std_dev, .. } => Some(std_dev),
        }
    }
}

/// Candidate summary ranked by Student-t 95 % lower confidence bound (`arXiv:2610.17184`, §3 Scoring).
#[derive(Clone, Debug, PartialEq)]
pub struct CandidateBound {
    /// Snapshot content hash.
    pub snapshot: SnapshotHash,
    /// Number of positive true evaluations for this snapshot.
    pub samples: usize,
    /// Median score (the score reported if this candidate wins).
    pub median: PositiveScore,
    /// Sample arithmetic mean across positive true evaluations.
    pub mean: f64,
    /// Sample dispersion and lower confidence bound (single-sample vs multi-sample Student-t).
    pub confidence: CandidateConfidence,
}

/// Stored metadata for one declared target.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TargetRecord {
    share: AmdahlShare,
    description: String,
}

/// Stored metadata and pooled scores for one registered yardstick.
#[derive(Clone, Debug, PartialEq, Eq)]
struct YardstickRecord {
    target: TargetId,
    kind: YardstickKind,
    costs_ms: Vec<Millis>,
    scores: BTreeMap<SnapshotHash, Vec<PositiveScore>>,
}

/// Stored true evaluation samples for one snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TrueSnapshot {
    scores: Vec<PositiveScore>,
    failed: usize,
    costs_ms: Vec<Millis>,
}

/// Deterministic in-memory accumulator of targets, yardsticks, and pooled true evaluations.
///
/// Multiple workers sharing one yardstick pool their true evaluations automatically via content-hashed
/// [`SnapshotHash`] keys (`arXiv:2610.17184`, Appendix A.1).
#[derive(Clone, Debug, Default)]
pub struct FidelityTracker {
    targets: BTreeMap<TargetId, TargetRecord>,
    yardsticks: BTreeMap<YardstickId, YardstickRecord>,
    true_evals: BTreeMap<SnapshotHash, TrueSnapshot>,
}

impl FidelityTracker {
    /// Creates an empty tracker.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            targets: BTreeMap::new(),
            yardsticks: BTreeMap::new(),
            true_evals: BTreeMap::new(),
        }
    }

    /// Declares (or updates) an optimization target with its estimated Amdahl share `w_T`.
    pub fn declare_target(&mut self, id: TargetId, share: AmdahlShare, description: String) {
        self.targets.insert(id, TargetRecord { share, description });
    }

    /// Registers a yardstick for an already-declared target.
    ///
    /// # Errors
    ///
    /// [`FidelityError::UnknownTarget`] if `target` has not been declared yet.
    pub fn register_yardstick(
        &mut self,
        id: YardstickId,
        target: TargetId,
        kind: YardstickKind,
        initial_cost: Millis,
    ) -> Result<(), FidelityError> {
        if !self.targets.contains_key(&target) {
            return Err(FidelityError::UnknownTarget {
                target: target.to_string(),
            });
        }
        let mut costs_ms = Vec::new();
        if initial_cost.get() > 0 {
            costs_ms.push(initial_cost);
        }
        self.yardsticks.insert(
            id,
            YardstickRecord {
                target,
                kind,
                costs_ms,
                scores: BTreeMap::new(),
            },
        );
        Ok(())
    }

    /// Records one true evaluation `f(x)` for `snapshot`.
    pub fn record_true_eval(&mut self, snapshot: SnapshotHash, outcome: EvalOutcome, cost: Millis) {
        let entry = self.true_evals.entry(snapshot).or_default();
        if cost.get() > 0 {
            entry.costs_ms.push(cost);
        }
        match outcome {
            EvalOutcome::Scored(score) => entry.scores.push(score),
            EvalOutcome::Failed => entry.failed = entry.failed.saturating_add(1),
        }
    }

    /// Records one yardstick evaluation `g_T(x)` for `snapshot`.
    ///
    /// # Errors
    ///
    /// [`FidelityError::UnknownYardstick`] if `yardstick` has not been registered.
    pub fn record_yardstick_eval(
        &mut self,
        yardstick: &YardstickId,
        snapshot: SnapshotHash,
        outcome: EvalOutcome,
        cost: Millis,
    ) -> Result<(), FidelityError> {
        let Some(record) = self.yardsticks.get_mut(yardstick) else {
            return Err(FidelityError::UnknownYardstick {
                yardstick: yardstick.to_string(),
            });
        };
        if cost.get() > 0 {
            record.costs_ms.push(cost);
        }
        match outcome {
            EvalOutcome::Scored(score) => {
                record.scores.entry(snapshot).or_default().push(score);
            }
            EvalOutcome::Failed => {}
        }
        Ok(())
    }

    /// Applies one append-only ledger [`Record`] deterministically.
    ///
    /// # Errors
    ///
    /// [`FidelityError::UnknownTarget`] or [`FidelityError::UnknownYardstick`] if records arrive out of dependency
    /// order.
    pub fn apply(&mut self, record: Record) -> Result<(), FidelityError> {
        match record {
            Record::TargetDeclared {
                target,
                share,
                description,
                ..
            } => {
                self.declare_target(target, share, description);
                Ok(())
            }
            Record::YardstickRegistered {
                yardstick,
                target,
                yardstick_kind,
                cost_ms,
                ..
            } => self.register_yardstick(yardstick, target, yardstick_kind, cost_ms),
            Record::TrueEval {
                snapshot,
                outcome,
                cost_ms,
                ..
            } => {
                self.record_true_eval(snapshot, outcome, cost_ms);
                Ok(())
            }
            Record::YardstickEval {
                yardstick,
                snapshot,
                outcome,
                cost_ms,
                ..
            } => self.record_yardstick_eval(&yardstick, snapshot, outcome, cost_ms),
        }
    }

    /// Self-measured relative evaluation noise across all repeated true evaluations (`arXiv:2610.17184`, Appendix A.1).
    #[must_use]
    pub fn noise_estimate(&self, policy: &FidelityPolicy) -> NoiseEstimate {
        let groups: Vec<&[PositiveScore]> = self
            .true_evals
            .values()
            .filter(|snap| snap.scores.len() >= 2)
            .map(|snap| snap.scores.as_slice())
            .collect();
        stats::pooled_log_noise(&groups, policy.min_separation)
    }

    /// Median true-evaluation cost in milliseconds across all recorded true evaluations with positive duration.
    #[must_use]
    pub fn median_true_cost_ms(&self) -> Option<f64> {
        median_millis(
            self.true_evals
                .values()
                .flat_map(|snap| snap.costs_ms.iter()),
        )
    }

    /// Evaluates one yardstick against pooled true evaluations under `policy`.
    ///
    /// # Errors
    ///
    /// [`FidelityError::InvalidPolicy`] when `policy` is invalid, or [`FidelityError::UnknownYardstick`] /
    /// [`FidelityError::UnknownTarget`] when the referenced entity does not exist.
    pub fn evaluate_yardstick(
        &self,
        yardstick: &YardstickId,
        policy: &FidelityPolicy,
    ) -> Result<YardstickReport, FidelityError> {
        policy.validate()?;
        let Some(record) = self.yardsticks.get(yardstick) else {
            return Err(FidelityError::UnknownYardstick {
                yardstick: yardstick.to_string(),
            });
        };
        let Some(target) = self.targets.get(&record.target) else {
            return Err(FidelityError::UnknownTarget {
                target: record.target.to_string(),
            });
        };

        let mut true_scores = Vec::new();
        let mut yardstick_scores = Vec::new();
        for (snapshot, g_samples) in &record.scores {
            let Some(true_snap) = self.true_evals.get(snapshot) else {
                continue;
            };
            let (Some(f_med), Some(g_med)) = (
                stats::median_positive(&true_snap.scores),
                stats::median_positive(g_samples),
            ) else {
                continue;
            };
            true_scores.push(f_med.get());
            yardstick_scores.push(g_med.get());
        }

        let noise = self.noise_estimate(policy);
        let status = classify_yardstick(&true_scores, &yardstick_scores, noise, policy);
        let yardstick_cost_ms = median_millis(&record.costs_ms);
        let speed_ratio = match (self.median_true_cost_ms(), yardstick_cost_ms) {
            (Some(cf), Some(cg)) if cg > 0.0 => Some(cf / cg),
            _ => None,
        };

        Ok(YardstickReport {
            yardstick: yardstick.clone(),
            target: record.target.clone(),
            kind: record.kind,
            amdahl_ceiling: target.share.max_speedup(),
            speed_ratio,
            shared_states: true_scores.len(),
            status,
        })
    }

    /// Re-evaluates every registered yardstick in deterministic `YardstickId` order.
    ///
    /// # Errors
    ///
    /// [`FidelityError::InvalidPolicy`] when `policy` is invalid.
    pub fn evaluate_all_yardsticks(
        &self,
        policy: &FidelityPolicy,
    ) -> Result<Vec<YardstickReport>, FidelityError> {
        policy.validate()?;
        let mut reports = Vec::with_capacity(self.yardsticks.len());
        for id in self.yardsticks.keys() {
            reports.push(self.evaluate_yardstick(id, policy)?);
        }
        Ok(reports)
    }

    /// Ranks all passing snapshots by one-sided 95 % Student-t lower confidence bound descending (`arXiv:2610.17184`,
    /// §3 Scoring).
    ///
    /// Snapshots with at least two passing true evaluations (which have a statistical lower confidence bound) rank
    /// ahead of single-evaluation snapshots; ties break by median score descending, then `SnapshotHash` ascending.
    #[must_use]
    pub fn rank_candidates(&self) -> Vec<CandidateBound> {
        let mut ranked: Vec<CandidateBound> = self
            .true_evals
            .iter()
            .filter(|(_, snap)| snap.failed == 0 && !snap.scores.is_empty())
            .filter_map(|(hash, snap)| stats::candidate_bound(hash.clone(), &snap.scores))
            .collect();

        sort::by(&mut ranked, compare_candidates);
        ranked
    }
}

/// Deterministic total ordering for [`CandidateBound`]: highest LCB first, then single-sample medians descending.
fn compare_candidates(a: &CandidateBound, b: &CandidateBound) -> Ordering {
    match (
        a.confidence.lower_confidence_bound(),
        b.confidence.lower_confidence_bound(),
    ) {
        (Some(la), Some(lb)) => lb
            .total_cmp(&la)
            .then_with(|| b.median.cmp(&a.median))
            .then_with(|| a.snapshot.cmp(&b.snapshot)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => b
            .median
            .cmp(&a.median)
            .then_with(|| a.snapshot.cmp(&b.snapshot)),
    }
}

/// Median duration in milliseconds for positive entries.
///
/// Individual evaluation durations exceeding `u32::MAX` ms (~49.7 days) saturate to `u32::MAX` so `f64::from` avoids
/// lossy `u64 as f64` casts while remaining strictly positive (R7).
fn median_millis<'a>(costs: impl IntoIterator<Item = &'a Millis>) -> Option<f64> {
    let scores: Vec<PositiveScore> = costs
        .into_iter()
        .filter_map(|ms| {
            let raw = u32::try_from(ms.get()).map_or(f64::from(u32::MAX), f64::from);
            PositiveScore::new(raw).ok()
        })
        .collect();
    stats::median_positive(&scores).map(PositiveScore::get)
}

/// Runs the Appendix A.1 decision tree over shared `(f, g_T)` pairs and self-measured noise.
fn classify_yardstick(
    true_scores: &[f64],
    yardstick_scores: &[f64],
    noise: NoiseEstimate,
    policy: &FidelityPolicy,
) -> YardstickStatus {
    let separation = match noise {
        NoiseEstimate::Unmeasured => {
            let preview =
                stats::restricted_kendall(true_scores, yardstick_scores, policy.min_separation);
            return YardstickStatus::Untested {
                reason: UntestedReason::NoiseUnmeasured,
                resolved_states: preview.resolved_states,
                resolved_pairs: preview.resolved_pairs,
                tau: preview.tau,
            };
        }
        NoiseEstimate::Measured {
            effective_separation,
            ..
        } => effective_separation,
    };

    let summary = stats::restricted_kendall(true_scores, yardstick_scores, separation);
    let Some(tau) = summary.tau else {
        return YardstickStatus::Untested {
            reason: if summary.resolved_states < policy.min_resolved_states {
                UntestedReason::TooFewResolvedStates {
                    have: summary.resolved_states,
                    need: policy.min_resolved_states,
                }
            } else {
                UntestedReason::NoUntiedResolvedPairs
            },
            resolved_states: summary.resolved_states,
            resolved_pairs: summary.resolved_pairs,
            tau: None,
        };
    };

    let alpha = policy.significance.alpha();
    if summary.resolved_states < policy.min_resolved_states {
        // Appendix A.1: a significantly negative tau forces switching kind once enough states exist to test
        // significance at `alpha` (i.e. `1 / n! <= alpha`), even before reaching the full validation bar; otherwise
        // stay Untested.
        if min_exact_p(summary.resolved_states) <= alpha && tau < 0.0 {
            let (_, p_neg) = stats::permutation_p_values(
                true_scores,
                yardstick_scores,
                separation,
                tau,
                policy.mc_permutations,
                policy.seed,
            );
            if p_neg <= alpha {
                return YardstickStatus::Invalidated {
                    tau,
                    p_value: p_neg,
                    resolved_states: summary.resolved_states,
                    resolved_pairs: summary.resolved_pairs,
                    cause: InvalidationCause::SignificantlyNegative,
                };
            }
        }
        return YardstickStatus::Untested {
            reason: UntestedReason::TooFewResolvedStates {
                have: summary.resolved_states,
                need: policy.min_resolved_states,
            },
            resolved_states: summary.resolved_states,
            resolved_pairs: summary.resolved_pairs,
            tau: Some(tau),
        };
    }

    let (p_pos, p_neg) = stats::permutation_p_values(
        true_scores,
        yardstick_scores,
        separation,
        tau,
        policy.mc_permutations,
        policy.seed,
    );
    let enforces_p = policy
        .significance
        .enforces_p_value(summary.resolved_states);

    if tau >= policy.tau_min && (!enforces_p || p_pos <= alpha) {
        YardstickStatus::Validated {
            tau,
            p_value: p_pos,
            resolved_states: summary.resolved_states,
            resolved_pairs: summary.resolved_pairs,
        }
    } else if tau < 0.0 && (p_neg <= alpha || (!enforces_p && tau <= -policy.tau_min)) {
        YardstickStatus::Invalidated {
            tau,
            p_value: p_neg,
            resolved_states: summary.resolved_states,
            resolved_pairs: summary.resolved_pairs,
            cause: InvalidationCause::SignificantlyNegative,
        }
    } else {
        YardstickStatus::Invalidated {
            tau,
            p_value: p_pos,
            resolved_states: summary.resolved_states,
            resolved_pairs: summary.resolved_pairs,
            cause: InvalidationCause::LowCorrelation,
        }
    }
}

#[cfg(test)]
mod tests;
