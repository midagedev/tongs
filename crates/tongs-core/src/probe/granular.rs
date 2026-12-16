use std::fmt::Write as _;

use crate::engine::openai::{OpenAi, OpenAiError};
use crate::engine::{Engine, ModelName};
use crate::facts::{Fact, PositiveTokens, ReuseModel};
use crate::outcome::apply_model;
use crate::units::{Tokens, UnixMillis};
use crate::wire::{
    ChatRequest, ExtraFields, RequestFields, Temperature, UserPart, WireHeader, WireMessage,
    WireVersion,
};

use super::{Ask, Asked, Failure, RATE_FLOOR, Seats, counts_of};

// PIN(2026-12-14): measured [m: live glm-5.4 2026-12-14 cached 0 at 3,265 tokens and 5,120 at 5,148 tokens]; exceeds
// 1,024- (OpenAI), 2,048- (Gemini/Sonnet), and 4,096-token (Anthropic Opus/Haiku, Z.AI GLM-5.4) hosted cache minimums
// while keeping cold warm-up cost compact (~4.6k input tokens, 1 completion token).
pub const DEFAULT_START_TOKENS: Tokens = Tokens::new(4_600);

// PIN(2026-12-14): design value [d]; enough for 3 step-pinning pairs plus up to 13 binary-search pairs (covering down
// to `step = 16` across a 4,600-token span) while guaranteeing termination well within [`super::BOUND`].
pub const DEFAULT_MAX_PAIRS: u32 = 16;

// PIN(2026-12-14): design value [d]; 1 completion token minimizes latency and output cost while still returning full
// prompt usage counts.
const PROBE_ANSWER: Tokens = Tokens::new(1);

// PIN(2026-12-14): design value [u], leaves room for step-pinning extensions and chat-template framing inside the window.
const WINDOW_MARGIN: Tokens = Tokens::new(512);

// PIN(2026-12-14): design value [u], 173 is prime and exceeds 128 so it crosses 16-, 32-, 64- and 128-token blocks
// without landing on a power-of-two boundary.
const INITIAL_STEP_JUMP: u64 = 173;

// PIN(2026-12-14): design value [d]; 37 is prime and avoids landing on 16-, 32-, 64-, or 128-token multiples.
const STEP_PROBE_PRIME_OFFSET: u64 = 37;

const WORDS: [&str; 32] = [
    "harbor", "lantern", "cedar", "granite", "orchard", "compass", "velvet", "quarry", "sparrow",
    "boulder", "thicket", "vessel", "meadow", "canyon", "anchor", "timber", "falcon", "pebble",
    "willow", "beacon", "channel", "summit", "clover", "rivet", "tundra", "fossil", "garnet",
    "linden", "plover", "shingle", "yarrow", "zenith",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GranularSample {
    pub prompt: Tokens,
    pub cached: Tokens,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GranularOptions {
    pub start_tokens: Tokens,
    pub max_pairs: u32,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GranularInference {
    NeedInitial,
    NoReuse {
        max_prompt: Tokens,
    },
    CachedAbovePrompt,
    NoRule,
    NeedStep {
        candidate_step: Option<PositiveTokens>,
        anchor_cached: Tokens,
        max_gap: Tokens,
    },
    NeedMin {
        step: PositiveTokens,
        lo_exclusive: Tokens,
        hi_inclusive: Tokens,
    },
    Determined(ReuseModel),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GranularSeen {
    pub model: ReuseModel,
    pub samples: Vec<GranularSample>,
    pub requests: u32,
}

impl GranularSeen {
    #[must_use]
    pub fn fact(&self, server_version: &str) -> Fact<ReuseModel> {
        Fact::probed(self.model, self.requests, server_version)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GranularResult {
    Measured(GranularSeen),
    NoReuse {
        prompt: Tokens,
        requests: u32,
    },
    NoRule {
        samples: Vec<GranularSample>,
        requests: u32,
    },
    CountsNotReported {
        requests: u32,
    },
    RequestFailed {
        error: Box<OpenAiError>,
        requests: u32,
    },
    Bound {
        samples: Vec<GranularSample>,
        requests: u32,
    },
}

const fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let rem = a % b;
        a = b;
        b = rem;
    }
    a
}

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
                let steps_above = (lo - min_floor) / step_val + 1;
                min_floor.saturating_add(steps_above.saturating_mul(step_val))
            };
            if first >= hi {
                return None;
            }
            let count = (hi - first) / step_val;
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

#[derive(Default)]
struct Calibrator {
    points: Vec<(usize, u64)>,
}

impl Calibrator {
    fn record(&mut self, words: usize, prompt_tokens: u64) {
        self.points.push((words, prompt_tokens));
    }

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
            let est = u128::from(target_tokens).saturating_mul(2) / 3;
            return usize::try_from(est.max(1)).unwrap_or(usize::MAX);
        }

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

fn build_request(
    model: &ModelName,
    mark: u64,
    slot: u32,
    words: usize,
    extra: &ExtraFields,
) -> ChatRequest {
    let mut text = format!("Check {mark}-{slot}.");
    text.reserve(words.saturating_mul(8));
    for idx in 0..words {
        if let Some(word) = WORDS.get(idx % WORDS.len()) {
            text.push(' ');
            text.push_str(word);
        }
        if idx % 4 == 3 && write!(text, " {idx}").is_err() {
            break;
        }
    }
    let mut fields = RequestFields::model(model.clone());
    fields.extra.clone_from(extra);
    fields.max_tokens = Some(PROBE_ANSWER);
    // WHY: 0.0 is a valid temperature; the unit tests below check it is always set.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbePhase {
    InitialPair,
    Refining,
}

fn failure_result(failure: Failure, samples: Vec<GranularSample>, requests: u32) -> GranularResult {
    match failure {
        Failure::Request(error) => GranularResult::RequestFailed {
            error: Box::new(error),
            requests,
        },
        Failure::NoUsage | Failure::UsageIncomplete => {
            GranularResult::CountsNotReported { requests }
        }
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

pub async fn probe_granular(
    engine: &OpenAi,
    seats: &Seats<'_>,
    started: UnixMillis,
    options: GranularOptions,
    extra: &ExtraFields,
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
        let request = build_request(&model, mark, slot, words, extra);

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
        let deepseek = [sample(160, 128), sample(235, 192), sample(90, 64)];
        assert_eq!(
            infer_granular(&deepseek),
            GranularInference::Determined(granular(64, 64)),
            "when hi equals step, min == step is immediately unique without a zero sample"
        );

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
        let a = build_request(&model, 7, 0, 20, &ExtraFields::new());
        let b = build_request(&model, 7, 1, 20, &ExtraFields::new());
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
