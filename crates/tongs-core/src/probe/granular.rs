//! Probing a hosted prompt cache's granular rule (`granular:MIN:STEP`, design §4.3).
//!
//! A hosted API often caches nothing under a threshold `min` (for example 1,024 tokens) and then reuses whole
//! blocks of `step` tokens (64 or 128). The short ~230-token prompt of [`super::run`] falls under `min` and shows
//! `no_reuse`, leaving every session verdict `no_floor`.
//!
//! [`probe_granular`] sends bounded exact-repeat pairs of distinct prompts at calibrated lengths:
//!
//! 1. a pair above common hosted thresholds (default [`DEFAULT_START_TOKENS`]) to confirm caching and calibrate the
//!    server's tokenizer;
//! 2. at most a few longer pairs until the cached counts uniquely pin `step` (every positive difference is a multiple
//!    of `step` and at least one gap `prompt - cached` exceeds every proper divisor of that `gcd`);
//! 3. a binary search over the remaining discrete candidates `min ≡ cached (mod step)` until `min` is uniquely
//!    pinned, verified against [`crate::outcome::apply_model`] on every sample collected.
//!
//! The pure inference function [`infer_granular`] holds all the arithmetic and is testable without a server.

use std::fmt::Write as _;

use crate::engine::openai::{OpenAi, OpenAiError};
use crate::engine::{Engine, ModelName};
use crate::facts::{Fact, PositiveTokens, ReuseModel};
use crate::outcome::apply_model;
use crate::units::{Tokens, UnixMillis};
use crate::wire::{
    ChatRequest, RequestFields, Temperature, UserPart, WireHeader, WireMessage, WireVersion,
};

use super::{Ask, Asked, Failure, RATE_FLOOR, Seats, counts_of};

/// Default starting prompt length, in estimated tokens, for the first exact-repeat pair.
// PIN(2026-12-14): measured [m: live glm-5.4 2026-12-14 cached 0 at 3,265 tokens and 5,120 at 5,148 tokens]; exceeds
// 1,024- (OpenAI), 2,048- (Gemini/Sonnet), and 4,096-token (Anthropic Opus/Haiku, Z.AI GLM-5.4) hosted cache minimums
// while keeping cold warm-up cost compact (~4.6k input tokens, 1 completion token).
pub const DEFAULT_START_TOKENS: Tokens = Tokens::new(4_600);

/// Default maximum number of exact-repeat pairs (`2 * DEFAULT_MAX_PAIRS` chat requests) before stopping as bounded.
// PIN(2026-12-14): design value [d]; enough for 3 step-pinning pairs plus up to 13 binary-search pairs (covering down
// to `step = 16` across a 4,600-token span) while guaranteeing termination well within [`super::BOUND`].
pub const DEFAULT_MAX_PAIRS: u32 = 16;

/// Answer-token ceiling for every granular-cache probe request: only prompt counts matter, not generated text.
// PIN(2026-12-14): design value [d]; 1 completion token minimizes latency and output cost while still returning full
// prompt usage counts.
const PROBE_ANSWER: Tokens = Tokens::new(1);

/// Reserve subtracted when clamping [`GranularOptions::start_tokens`] to a small declared context window.
// PIN(2026-12-14): design value [u], leaves room for step-pinning extensions and chat-template framing inside the window.
const WINDOW_MARGIN: Tokens = Tokens::new(512);

/// Initial prime-ish token jump used after the first positive sample to cross at least one `step` boundary and land
/// away from block edges.
// PIN(2026-12-14): design value [u], 173 is prime and exceeds 128 so it crosses 16-, 32-, 64- and 128-token blocks
// without landing on a power-of-two boundary.
const INITIAL_STEP_JUMP: u64 = 173;

/// Prime token offset added to `2 * max_gap` when stepping beyond an observed non-cached tail so the next prompt lands
/// strictly past the candidate block boundary rather than on a power-of-two edge.
// PIN(2026-12-14): design value [d]; 37 is prime and avoids landing on 16-, 32-, 64-, or 128-token multiples.
const STEP_PROBE_PRIME_OFFSET: u64 = 37;

/// Distinct short English words used to build non-repetitive probe prompts of calibrated length without triggering
/// repeated-chunk compression in a tokenizer.
const WORDS: [&str; 32] = [
    "harbor", "lantern", "cedar", "granite", "orchard", "compass", "velvet", "quarry", "sparrow",
    "boulder", "thicket", "vessel", "meadow", "canyon", "anchor", "timber", "falcon", "pebble",
    "willow", "beacon", "channel", "summit", "clover", "rivet", "tundra", "fossil", "garnet",
    "linden", "plover", "shingle", "yarrow", "zenith",
];

/// One exact-repeat observation: sending the same prompt twice reported `prompt` tokens and `cached` reused tokens on
/// the repeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GranularSample {
    /// Total prompt tokens reported for the repeated request.
    pub prompt: Tokens,
    /// Cached prompt tokens reported on the exact repeat.
    pub cached: Tokens,
}

/// Configuration for [`probe_granular`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GranularOptions {
    /// Target token count for the initial warm-up pair (clamped automatically if the server declares a smaller window).
    pub start_tokens: Tokens,
    /// Maximum number of exact-repeat pairs (`2 * max_pairs` chat requests) this probe may send.
    pub max_pairs: u32,
    /// Optional prompt length already known to cache `0` tokens (for example, from [`super::run`]'s short-prompt
    /// repeat), seeding the lower bound on `min` before any new request is sent.
    pub known_zero_at: Option<Tokens>,
}

impl Default for GranularOptions {
    fn default() -> Self {
        Self {
            start_tokens: DEFAULT_START_TOKENS,
            max_pairs: DEFAULT_MAX_PAIRS,
            known_zero_at: None,
        }
    }
}

/// Pure inference step over a set of exact-repeat [`GranularSample`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GranularInference {
    /// No samples have been collected yet.
    NeedInitial,
    /// Every sample reported `cached == 0`.
    NoReuse {
        /// The largest prompt length tested so far.
        max_prompt: Tokens,
    },
    /// At least one sample reported `cached > prompt`, which is invalid.
    CachedAbovePrompt,
    /// The collected samples contradict every `ReuseModel::Granular { min, step }`.
    NoRule,
    /// Positive reuse was seen, but `step` is not yet uniquely pinned.
    NeedStep {
        /// Current `gcd` of positive cached differences when at least two distinct positive cached counts exist;
        /// `None` when all positive samples had the same `cached` count.
        candidate_step: Option<PositiveTokens>,
        /// Largest positive `cached` count seen so far, used as an anchor for the next length jump.
        anchor_cached: Tokens,
        /// Largest `prompt - cached` gap seen across positive samples.
        max_gap: Tokens,
    },
    /// `step` is uniquely pinned, and `min` lies in `(lo_exclusive, hi_inclusive]` congruent to `hi_inclusive` modulo
    /// `step` with at least two candidate values remaining.
    NeedMin {
        /// Uniquely pinned block step.
        step: PositiveTokens,
        /// Largest prompt length observed with `cached == 0` (`min > lo_exclusive`).
        lo_exclusive: Tokens,
        /// Smallest positive `cached` count observed (`min <= hi_inclusive`).
        hi_inclusive: Tokens,
    },
    /// Both `min` and `step` are uniquely pinned and verified against every sample.
    Determined(ReuseModel),
}

/// The measured granular cache rule and the evidence that proved it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GranularSeen {
    /// The uniquely determined [`ReuseModel::Granular`] rule.
    pub model: ReuseModel,
    /// Every exact-repeat sample collected during the probe (including any seeded zero sample).
    pub samples: Vec<GranularSample>,
    /// Total chat requests sent to the server.
    pub requests: u32,
}

impl GranularSeen {
    /// The reuse fact this probe measured, tagged with `server_version` (or `"unknown"`).
    #[must_use]
    pub fn fact(&self, server_version: &str) -> Fact<ReuseModel> {
        Fact::probed(self.model, self.requests, server_version)
    }
}

/// Outcome of [`probe_granular`]: every branch is named with its evidence (R4, R40).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GranularResult {
    /// Uniquely measured `ReuseModel::Granular { min, step }`.
    Measured(GranularSeen),
    /// Even the starting hosted-length prompt cached 0 tokens on its exact repeat.
    NoReuse {
        /// The largest prompt length tested.
        prompt: Tokens,
        /// Total chat requests sent.
        requests: u32,
    },
    /// The server reported counts that contradict every `ReuseModel::Granular` rule (for example a live-append slot,
    /// a whole-sequence cache, or `cached > prompt`).
    NoRule {
        /// Samples collected up to the contradiction.
        samples: Vec<GranularSample>,
        /// Total chat requests sent.
        requests: u32,
    },
    /// The server reported no cached token counts, so cache granularity cannot be measured.
    CountsNotReported {
        /// Total chat requests sent.
        requests: u32,
    },
    /// A probe request failed at the transport, HTTP, or protocol layer.
    RequestFailed {
        /// The underlying adapter error (boxed so `GranularResult` stays compact; `docs/optimization.md`).
        error: Box<OpenAiError>,
        /// Total chat requests sent before stopping.
        requests: u32,
    },
    /// The run's time bound ([`super::BOUND`]) or pair budget ([`GranularOptions::max_pairs`]) was reached before
    /// both `min` and `step` were uniquely pinned.
    Bound {
        /// Samples collected before stopping.
        samples: Vec<GranularSample>,
        /// Total chat requests sent.
        requests: u32,
    },
}

/// Greatest common divisor by Euclid's algorithm.
const fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let rem = a % b;
        a = b;
        b = rem;
    }
    a
}

/// Smallest prime factor of `n` (`n >= 2`).
fn smallest_prime_factor(n: u64) -> u64 {
    if n.is_multiple_of(2) {
        return 2;
    }
    let mut divisor = 3_u64;
    while divisor.saturating_mul(divisor) <= n {
        if n.is_multiple_of(divisor) {
            return divisor;
        }
        divisor += 2;
    }
    n
}

/// Infers as much of `ReuseModel::Granular { min, step }` as `samples` mathematically prove.
///
/// For any `Granular { min, step }`, an exact-repeat observation `(p, c)` satisfies:
/// - `c <= p`;
/// - if `c == 0`, then `p < min`;
/// - if `c > 0`, then `min <= c`, `c ≡ min (mod step)`, and `p - c < step`.
///
/// Therefore `step` must divide `gcd({ |c_i - c_j| })` across positive samples and exceed `max(p_i - c_i)`. When
/// `max_gap` reaches or exceeds `step_gcd / smallest_prime_factor(step_gcd)`, `step = step_gcd` is the unique divisor
/// still valid. Once `step` is pinned, `min` is uniquely pinned as `hi` as soon as the next smaller congruent positive
/// candidate `hi - step` is at or below `lo` (or does not exist).
#[must_use]
pub fn infer_granular(samples: &[GranularSample]) -> GranularInference {
    if samples.is_empty() {
        return GranularInference::NeedInitial;
    }
    let mut max_prompt = 0_u64;
    let mut lo_zero = 0_u64;
    let mut first_pos: Option<u64> = None;
    let mut hi_pos = u64::MAX;
    let mut max_pos = 0_u64;
    let mut max_gap = 0_u64;
    let mut step_gcd = 0_u64;

    for sample in samples {
        let prompt = sample.prompt.get();
        let cached = sample.cached.get();
        if cached > prompt {
            return GranularInference::CachedAbovePrompt;
        }
        max_prompt = max_prompt.max(prompt);
        if cached == 0 {
            lo_zero = lo_zero.max(prompt);
            continue;
        }
        hi_pos = hi_pos.min(cached);
        max_pos = max_pos.max(cached);
        max_gap = max_gap.max(prompt - cached);
        match first_pos {
            None => first_pos = Some(cached),
            Some(base) => step_gcd = gcd(step_gcd, cached.abs_diff(base)),
        }
    }

    if first_pos.is_none() {
        return GranularInference::NoReuse {
            max_prompt: Tokens::new(max_prompt),
        };
    }
    if lo_zero >= hi_pos {
        return GranularInference::NoRule;
    }
    if step_gcd == 0 {
        return GranularInference::NeedStep {
            candidate_step: None,
            anchor_cached: Tokens::new(max_pos),
            max_gap: Tokens::new(max_gap),
        };
    }
    if step_gcd <= max_gap {
        return GranularInference::NoRule;
    }

    let step_unique = if step_gcd == 1 {
        max_gap == 0
    } else {
        let second_largest = step_gcd / smallest_prime_factor(step_gcd);
        max_gap >= second_largest
    };
    let Some(step) = PositiveTokens::new(Tokens::new(step_gcd)) else {
        return GranularInference::NoRule;
    };
    if !step_unique {
        return GranularInference::NeedStep {
            candidate_step: Some(step),
            anchor_cached: Tokens::new(max_pos),
            max_gap: Tokens::new(max_gap),
        };
    }

    // `step` is uniquely pinned. Check if any smaller positive candidate congruent to `hi_pos (mod step)` remains
    // strictly above `lo_zero`. (Note: `min = 0` and `min = step` produce identical floors for every prefix length, so
    // the canonical positive minimum is at least `r_pos = if r == 0 { step } else { r }`.)
    let residue = hi_pos % step_gcd;
    let min_floor = if residue == 0 { step_gcd } else { residue };
    let prev_candidate = hi_pos
        .checked_sub(step_gcd)
        .filter(|prev| *prev >= min_floor);
    if prev_candidate.is_some_and(|prev| prev > lo_zero) {
        return GranularInference::NeedMin {
            step,
            lo_exclusive: Tokens::new(lo_zero),
            hi_inclusive: Tokens::new(hi_pos),
        };
    }

    let model = ReuseModel::Granular {
        min: Tokens::new(hi_pos),
        step,
    };
    let all_fit = samples
        .iter()
        .all(|sample| apply_model(sample.prompt, sample.prompt, model, false) == sample.cached);
    if all_fit {
        GranularInference::Determined(model)
    } else {
        GranularInference::NoRule
    }
}

/// Chooses the next target prompt length (in tokens) to resolve a [`GranularInference`] step.
fn next_target(step_state: GranularInference, max_prompt: Tokens, start: Tokens) -> Option<u64> {
    match step_state {
        GranularInference::NeedInitial => Some(start.get()),
        GranularInference::NeedStep {
            candidate_step: None,
            max_gap,
            ..
        } => {
            let jump = INITIAL_STEP_JUMP.max(
                max_gap
                    .get()
                    .saturating_mul(2)
                    .saturating_add(STEP_PROBE_PRIME_OFFSET),
            );
            Some(max_prompt.get().saturating_add(jump))
        }
        GranularInference::NeedStep {
            candidate_step: Some(candidate),
            anchor_cached,
            ..
        } => {
            let d = candidate.get().get();
            let second = d / smallest_prime_factor(d);
            // Midpoint of `(second, d)`: if the true step is `d`, `cached` stays at `anchor_cached` and the gap lands
            // strictly above `second`; if the true step is `second`, `cached` jumps by `second` and leaves a gap large
            // enough to pin or narrow further.
            let offset = second.saturating_add((d - second) / 2).max(1);
            Some(anchor_cached.get().saturating_add(offset))
        }
        GranularInference::NeedMin {
            step,
            lo_exclusive,
            hi_inclusive,
        } => {
            let step_val = step.get().get();
            let hi = hi_inclusive.get();
            let lo = lo_exclusive.get();
            let residue = hi % step_val;
            let min_floor = if residue == 0 { step_val } else { residue };
            let first = if lo < min_floor {
                min_floor
            } else {
                // Smallest candidate strictly greater than `lo` congruent to `residue (mod step_val)`.
                let steps_above = (lo - min_floor) / step_val + 1;
                min_floor.saturating_add(steps_above.saturating_mul(step_val))
            };
            if first >= hi {
                return None;
            }
            let count = (hi - first) / step_val;
            // Test the lower-half median candidate `mid`, targeting the middle of `[mid, mid + step)` so small
            // tokenizer estimation jitter stays inside the same step bucket.
            let mid_index = count / 2;
            let mid_candidate = first.saturating_add(mid_index.saturating_mul(step_val));
            let intra_step = (step_val / 2).min(step_val.saturating_sub(1));
            Some(mid_candidate.saturating_add(intra_step))
        }
        GranularInference::Determined(_)
        | GranularInference::NoReuse { .. }
        | GranularInference::CachedAbovePrompt
        | GranularInference::NoRule => None,
    }
}

/// Online integer calibrator mapping probe word counts to the server's reported prompt token counts.
#[derive(Default)]
struct Calibrator {
    points: Vec<(usize, u64)>,
}

impl Calibrator {
    fn record(&mut self, words: usize, prompt_tokens: u64) {
        self.points.push((words, prompt_tokens));
    }

    /// Estimates the word count needed to produce `target_tokens` prompt tokens on this server, avoiding repeating a
    /// word count that was already sent.
    fn words_for(&self, target_tokens: u64) -> usize {
        let raw = self.estimate_raw(target_tokens).max(1);
        if let Some((_, actual)) = self.points.iter().find(|(w, _)| *w == raw) {
            if *actual < target_tokens {
                return raw.saturating_add(1);
            }
            if *actual > target_tokens {
                return raw.saturating_sub(1).max(1);
            }
        }
        raw
    }

    fn estimate_raw(&self, target_tokens: u64) -> usize {
        if self.points.is_empty() {
            // Each `" <word> <idx>"` pair is roughly ~2 tokens in BPE and ~2.25 tokens in tongs-fake's 4-byte rule;
            // using 1 word per 1.5 tokens starts near `target_tokens` on both.
            let est = u128::from(target_tokens).saturating_mul(2) / 3;
            return usize::try_from(est.max(1)).unwrap_or(usize::MAX);
        }

        // Look for the tightest lower and upper brackets around `target_tokens`.
        let mut lower: Option<(usize, u64)> = None;
        let mut upper: Option<(usize, u64)> = None;
        for &(w, p) in &self.points {
            if p <= target_tokens && lower.is_none_or(|(_, lp)| p > lp) {
                lower = Some((w, p));
            }
            if p >= target_tokens && upper.is_none_or(|(_, up)| p < up) {
                upper = Some((w, p));
            }
        }

        if let (Some((wl, pl)), Some((wu, pu))) = (lower, upper) {
            if pu > pl && wu >= wl {
                let num = u128::from(target_tokens - pl)
                    .saturating_mul(u128::try_from(wu - wl).unwrap_or(0));
                let den = u128::from(pu - pl);
                let delta = usize::try_from((num + den / 2) / den).unwrap_or(0);
                return wl.saturating_add(delta);
            }
            if pl == target_tokens {
                return wl;
            }
        }

        // Extrapolate from the two points with the widest prompt span, or scale proportionally from a single point.
        let Some((&first, rest)) = self.points.split_first() else {
            return 1;
        };
        let mut min_pt = first;
        let mut max_pt = first;
        for &pt in rest {
            if pt.1 < min_pt.1 {
                min_pt = pt;
            }
            if pt.1 > max_pt.1 {
                max_pt = pt;
            }
        }
        if max_pt.1 > min_pt.1 && max_pt.0 > min_pt.0 {
            let dw = u128::try_from(max_pt.0 - min_pt.0).unwrap_or(1);
            let dp = u128::from(max_pt.1 - min_pt.1);
            if target_tokens >= max_pt.1 {
                let add = u128::from(target_tokens - max_pt.1).saturating_mul(dw) / dp;
                return max_pt.0.saturating_add(usize::try_from(add).unwrap_or(0));
            }
            let sub = u128::from(min_pt.1 - target_tokens).saturating_mul(dw) / dp;
            return min_pt
                .0
                .saturating_sub(usize::try_from(sub).unwrap_or(min_pt.0))
                .max(1);
        }

        let (w0, p0) = first;
        if p0 == 0 {
            return w0.max(1);
        }
        let scaled = u128::from(target_tokens).saturating_mul(u128::try_from(w0).unwrap_or(1))
            / u128::from(p0);
        usize::try_from(scaled.max(1)).unwrap_or(usize::MAX)
    }
}

/// Builds a deterministic, non-repetitive prompt of `words` tokens-worth of words tagged with `(mark, slot)` so each
/// pair starts cold on a fresh cache key and its exact repeat tests that exact length.
fn build_request(model: &ModelName, mark: u64, slot: u32, words: usize) -> ChatRequest {
    let mut text = format!("Check {mark}-{slot}.");
    // Reserve roughly 8 bytes per word so we do a single allocation.
    text.reserve(words.saturating_mul(8));
    for idx in 0..words {
        if let Some(word) = WORDS.get(idx % WORDS.len()) {
            text.push(' ');
            text.push_str(word);
        }
        if idx % 4 == 3 {
            // Periodically inject an index so longer spans never repeat verbatim token windows.
            // R4 reason: writing to a `String` is infallible (`std::fmt::Write` for `String` never returns `Err`).
            if write!(text, " {idx}").is_err() {
                break;
            }
        }
    }
    let mut fields = RequestFields::model(model.clone());
    fields.max_tokens = Some(PROBE_ANSWER);
    // R4 reason: 0.0 is a valid temperature; the unit tests below check it is always set.
    fields.temperature = Temperature::new(0.0).ok();
    ChatRequest::new(
        WireVersion::CURRENT,
        WireHeader::new(None, None),
        vec![
            WireMessage::system(&text),
            WireMessage::user(&[UserPart::Text("Say ok.")]),
        ],
        fields,
    )
}

/// Clamps `start` to a small declared context window so the initial warm-up pair fits inside the server's window.
fn effective_start(start: Tokens, window: Option<Tokens>) -> Tokens {
    let Some(window) = window else {
        return start;
    };
    let room = window.get().saturating_sub(WINDOW_MARGIN.get());
    if room >= RATE_FLOOR.get() && room < start.get() {
        Tokens::new(room)
    } else {
        start
    }
}

/// Explicit phase of [`probe_granular`] so a caller-supplied [`GranularOptions::known_zero_at`] seed cannot
/// short-circuit the probe before the first hosted-length pair is sent (R40).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbePhase {
    /// No hosted-length exact-repeat pair has been measured yet.
    InitialPair,
    /// At least one hosted-length pair has been recorded; consult [`infer_granular`].
    Refining,
}

/// Maps a probe request failure into [`GranularResult`] exhaustively (R14).
fn failure_result(failure: Failure, samples: Vec<GranularSample>, requests: u32) -> GranularResult {
    match failure {
        Failure::Request(error) => GranularResult::RequestFailed {
            error: Box::new(error),
            requests,
        },
        Failure::NoUsage | Failure::UsageIncomplete => {
            GranularResult::CountsNotReported { requests }
        }
        // `probe_granular` constructs `WireRequest` directly (never `Err(NotBuilt)`) and sends plain prompts without
        // tools, so the remaining `Failure` variants are structurally unreachable here; mapping them to `NoRule` keeps
        // the match exhaustive with zero panics (R2, R14).
        Failure::NotBuilt(_)
        | Failure::NoRate
        | Failure::TooFewTokens { .. }
        | Failure::NoCall
        | Failure::CallAsText
        | Failure::BadCall { .. }
        | Failure::NoReuse { .. }
        | Failure::CachedAbovePrompt
        | Failure::NoRule { .. } => GranularResult::NoRule { samples, requests },
    }
}

/// Converts a terminal [`GranularInference`] state into [`GranularResult`], returning `None` when more samples are
/// still needed.
fn terminal_result(
    state: GranularInference,
    samples: Vec<GranularSample>,
    requests: u32,
) -> Result<GranularResult, Vec<GranularSample>> {
    match state {
        GranularInference::Determined(found) => Ok(GranularResult::Measured(GranularSeen {
            model: found,
            samples,
            requests,
        })),
        GranularInference::NoReuse { max_prompt } => Ok(GranularResult::NoReuse {
            prompt: max_prompt,
            requests,
        }),
        GranularInference::CachedAbovePrompt | GranularInference::NoRule => {
            Ok(GranularResult::NoRule { samples, requests })
        }
        GranularInference::NeedInitial
        | GranularInference::NeedStep { .. }
        | GranularInference::NeedMin { .. } => Err(samples),
    }
}

/// Measures a server's hosted `ReuseModel::Granular { min, step }` rule by sending bounded exact-repeat pairs of
/// calibrated prompt lengths, under [`super::BOUND`] counted from `started`.
///
/// Nothing is journaled and no session sees these requests.
///
/// # Cancel safety
///
/// Cancel safe: dropped at an await, the request in flight is cancelled and nothing is kept.
pub async fn probe_granular(
    engine: &OpenAi,
    seats: &Seats<'_>,
    started: UnixMillis,
    options: GranularOptions,
) -> GranularResult {
    let model = engine.id().served_model.clone();
    let window = engine.declared().and_then(|declared| declared.window);
    let start = effective_start(options.start_tokens, window);
    let mark = started.get();

    let mut ask = Ask::new(engine, seats, started);
    let mut calibrator = Calibrator::default();
    let mut samples = Vec::new();
    if let Some(zero_prompt) = options.known_zero_at {
        samples.push(GranularSample {
            prompt: zero_prompt,
            cached: Tokens::new(0),
        });
    }

    let mut phase = ProbePhase::InitialPair;
    for slot in 0..options.max_pairs {
        let state = match phase {
            ProbePhase::InitialPair => GranularInference::NeedInitial,
            ProbePhase::Refining => infer_granular(&samples),
        };
        samples = match terminal_result(state, samples, ask.sent()) {
            Ok(done) => return done,
            Err(remaining) => remaining,
        };
        let max_prompt = samples
            .iter()
            .map(|sample| sample.prompt)
            .max()
            .unwrap_or(start);
        let Some(target) = next_target(state, max_prompt, start) else {
            return GranularResult::Bound {
                samples,
                requests: ask.sent(),
            };
        };

        let words = calibrator.words_for(target);
        let request = build_request(&model, mark, slot, words);

        // First request of the pair warms the prompt in the server's cache.
        let warm = match ask.sample(Ok(request.clone())).await {
            Asked::Answer(done) => done,
            Asked::Failed(failure) => return failure_result(failure, samples, ask.sent()),
            Asked::Bound => {
                return GranularResult::Bound {
                    samples,
                    requests: ask.sent(),
                };
            }
        };
        if let Some(warm_counts) = counts_of(&warm) {
            calibrator.record(words, warm_counts.prompt.get());
        } else if let Some(wire_prompt) = warm.report.usage_prompt {
            calibrator.record(words, wire_prompt.get());
        }

        // Second request is an exact repeat, measuring `cached` at `prompt`.
        let repeat = match ask.sample(Ok(request)).await {
            Asked::Answer(done) => done,
            Asked::Failed(failure) => return failure_result(failure, samples, ask.sent()),
            Asked::Bound => {
                return GranularResult::Bound {
                    samples,
                    requests: ask.sent(),
                };
            }
        };
        let Some(repeat_counts) = counts_of(&repeat) else {
            return GranularResult::CountsNotReported {
                requests: ask.sent(),
            };
        };
        samples.push(GranularSample {
            prompt: repeat_counts.prompt,
            cached: repeat_counts.cached,
        });
        phase = ProbePhase::Refining;
        samples = match terminal_result(infer_granular(&samples), samples, ask.sent()) {
            Ok(done) => return done,
            Err(remaining) => remaining,
        };
    }

    GranularResult::Bound {
        samples,
        requests: ask.sent(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(prompt: u64, cached: u64) -> GranularSample {
        GranularSample {
            prompt: Tokens::new(prompt),
            cached: Tokens::new(cached),
        }
    }

    fn granular(min: u64, step: u64) -> ReuseModel {
        ReuseModel::Granular {
            min: Tokens::new(min),
            step: PositiveTokens::new(Tokens::new(step)).expect("test step > 0"),
        }
    }

    #[test]
    fn infer_granular_handles_empty_zero_and_invalid_samples() {
        assert_eq!(
            infer_granular(&[]),
            GranularInference::NeedInitial,
            "empty sample slice asks for an initial probe"
        );
        assert_eq!(
            infer_granular(&[sample(250, 0), sample(2200, 0)]),
            GranularInference::NoReuse {
                max_prompt: Tokens::new(2200)
            },
            "all-zero samples report NoReuse with the largest prompt"
        );
        assert_eq!(
            infer_granular(&[sample(1000, 1024)]),
            GranularInference::CachedAbovePrompt,
            "cached above prompt is rejected explicitly"
        );
        assert_eq!(
            infer_granular(&[sample(1100, 0), sample(1200, 1024)]),
            GranularInference::NoRule,
            "zero cache at 1100 contradicts positive cache at 1024"
        );
    }

    #[test]
    fn infer_granular_uniquely_pins_openai_1024_128_and_glm_1024_64_shapes() {
        // OpenAI shape: granular:1024:128
        let s1 = [sample(2210, 2176)];
        assert_eq!(
            infer_granular(&s1),
            GranularInference::NeedStep {
                candidate_step: None,
                anchor_cached: Tokens::new(2176),
                max_gap: Tokens::new(34),
            },
            "one positive sample cannot pin step yet"
        );

        let s2 = [sample(2210, 2176), sample(2385, 2304)];
        assert_eq!(
            infer_granular(&s2),
            GranularInference::NeedMin {
                step: PositiveTokens::new(Tokens::new(128)).expect("positive"),
                lo_exclusive: Tokens::new(0),
                hi_inclusive: Tokens::new(2176),
            },
            "difference 128 and gap 81 >= 64 uniquely pin step=128"
        );

        let s_done = [
            sample(2210, 2176),
            sample(2385, 2304),
            sample(1088, 1024),
            sample(960, 0),
        ];
        assert_eq!(
            infer_granular(&s_done),
            GranularInference::Determined(granular(1024, 128)),
            "zero at 960 and hit at 1024 pin min=1024 uniquely for step=128"
        );

        // GLM-5.4 shape: granular:1024:64
        let glm = [
            sample(2210, 2176),
            sample(2385, 2368),
            sample(2480, 2432),
            sample(1050, 1024),
            sample(980, 0),
        ];
        assert_eq!(
            infer_granular(&glm),
            GranularInference::Determined(granular(1024, 64)),
            "step=64 and min=1024 are uniquely pinned from 5 samples"
        );
    }

    #[test]
    fn infer_granular_handles_small_min_equal_to_step_and_rejects_live_append() {
        // DeepSeek shape: granular:64:64 (once hi == step, no smaller positive multiple exists)
        let deepseek = [sample(160, 128), sample(235, 192), sample(90, 64)];
        assert_eq!(
            infer_granular(&deepseek),
            GranularInference::Determined(granular(64, 64)),
            "when hi equals step, min == step is immediately unique without a zero sample"
        );

        // Non-zero residue: granular:100:64 (caches 100, 164, 228, ...). Without a zero sample >= 36,
        // `min = 36` is still congruent modulo 64 so `NeedMin` is required; adding a zero at 60 pins 100.
        let offset_ambiguous = [sample(265, 228), sample(330, 292), sample(120, 100)];
        assert_eq!(
            infer_granular(&offset_ambiguous),
            GranularInference::NeedMin {
                step: PositiveTokens::new(Tokens::new(64)).expect("positive"),
                lo_exclusive: Tokens::new(0),
                hi_inclusive: Tokens::new(100),
            },
            "without ruling out residue 36, min=100 is not yet unique"
        );
        let offset = [
            sample(265, 228),
            sample(330, 292),
            sample(120, 100),
            sample(60, 0),
        ];
        assert_eq!(
            infer_granular(&offset),
            GranularInference::Determined(granular(100, 64)),
            "ruling out residue 36 with zero at 60 pins non-zero residue min=100, step=64"
        );

        // LiveAppend { slack: 4 } contradicts Granular because gcd drops below gap 4.
        let live_append = [sample(2200, 2196), sample(2373, 2369), sample(2503, 2499)];
        assert_eq!(
            infer_granular(&live_append),
            GranularInference::NoRule,
            "live-append:4 is rejected as NoRule rather than misclassified as Granular"
        );
    }

    #[test]
    fn calibrator_interpolates_linearly_between_tightest_brackets() {
        let mut cal = Calibrator::default();
        cal.record(1000, 2000);
        cal.record(500, 1000);
        assert_eq!(
            cal.words_for(1500),
            750,
            "exact midpoint between brackets interpolates to 750 words"
        );
        assert_eq!(
            cal.words_for(2500),
            1250,
            "extrapolation above top bracket follows the measured slope"
        );
    }

    #[test]
    fn build_request_produces_distinct_valid_requests_with_zero_temperature() {
        let model = crate::engine::ModelName::new("m");
        let a = build_request(&model, 7, 0, 20);
        let b = build_request(&model, 7, 1, 20);
        assert_ne!(
            a.body(),
            b.body(),
            "different slots produce distinct cold cache keys"
        );
        let text = String::from_utf8(a.body()).expect("request body is UTF-8");
        assert!(
            text.contains(r#""max_tokens":1"#) && text.contains(r#""temperature":0"#),
            "granular probe sets max_tokens=1 and temperature=0: {text}"
        );
    }
}
