//! Pure statistical routines for `DuoDiscover` fidelity testing (`arXiv:2610.17184`, Appendix A.1 & §3).
//!
//! Zero external dependencies, zero `unsafe` (R1), zero panics or unchecked indexing (R2), total float comparisons
//! (`f64::total_cmp`, R5), type-erased sorting (`crate::sort::by`), and fully deterministic permutation sampling
//! (R42).

use std::cmp::Ordering;

use super::{CandidateBound, CandidateConfidence, NoiseEstimate, PositiveScore, SnapshotHash};
use crate::sort;

/// Exact 5th percentile of the chi-squared distribution (`chi2_{0.05, df}`) for `df = 1..=30`, used for the 95 %
/// upper confidence bound on the pooled log-residual standard deviation (`arXiv:2610.17184`, Appendix A.1).
// PIN(2026-12-14): 5th percentile of chi-squared distribution [r: NIST / Abramowitz & Stegun §26.4].
const CHI2_LOWER_05: [f64; 30] = [
    0.003_932_14,
    0.102_586_59,
    0.351_846_32,
    0.710_723_02,
    1.145_476_23,
    1.635_382_89,
    2.167_349_91,
    2.732_636_79,
    3.325_112_84,
    3.940_299_14,
    4.574_813_08,
    5.226_029_49,
    5.891_864_34,
    6.570_631_38,
    7.260_943_93,
    7.961_645_57,
    8.671_760_20,
    9.390_455_08,
    10.117_013_06,
    10.850_811_39,
    11.591_305_21,
    12.338_014_58,
    13.090_514_19,
    13.848_425_03,
    14.611_407_64,
    15.379_156_58,
    16.151_395_89,
    16.927_877_53,
    17.708_366_18,
    18.492_660_98,
];

/// Exact one-sided 95th percentile of Student's t distribution (`t_{0.95, df}`) for `df = 1..=30`, used for lower
/// confidence bound candidate selection (`arXiv:2610.17184`, §3 Scoring).
// PIN(2026-12-14): 95th percentile of Student's t distribution, one-sided alpha = 0.05 [r: NIST / Abramowitz & Stegun §26.7].
const STUDENT_T_95: [f64; 30] = [
    6.313_751_51,
    2.919_985_58,
    2.353_363_43,
    2.131_846_79,
    2.015_048_37,
    1.943_180_28,
    1.894_578_61,
    1.859_548_04,
    1.833_112_93,
    1.812_461_12,
    1.795_884_82,
    1.782_287_56,
    1.770_933_40,
    1.761_310_14,
    1.753_050_36,
    1.745_883_68,
    1.739_606_73,
    1.734_063_61,
    1.729_132_81,
    1.724_718_24,
    1.720_742_90,
    1.717_144_37,
    1.713_871_53,
    1.710_882_08,
    1.708_140_76,
    1.705_617_92,
    1.703_288_45,
    1.701_130_93,
    1.699_127_03,
    1.697_260_89,
];

/// Standard normal 95th percentile (`z_{0.95}`).
// PIN(2026-12-14): standard normal quantile Phi^{-1}(0.95) [r: Abramowitz & Stegun §26.2].
const Z_95: f64 = 1.644_853_626_951_472_2;

/// Maximum state count for exact permutation enumeration (`7! = 5,040`).
// PIN(2026-12-14): design value [d]; 7! = 5,040 permutations finishes in microseconds with zero Monte Carlo variance,
// while 8! = 40,320 transitions cleanly to deterministic Monte Carlo sampling.
pub(super) const EXACT_PERM_MAX_STATES: usize = 7;

/// Tolerance for float ties in permutation p-value comparisons.
// PIN(2026-12-14): design value [d]; guards against IEEE-754 rounding differences when comparing identical Kendall tau
// rational fractions across permuted orderings.
const TAU_EPS: f64 = 1e-12;

/// Positive lower floor on the Wilson-Hilferty cube-root base so `chi2_lower_05` stays strictly positive.
// PIN(2026-12-14): design value [d]; for df > 30 the analytic term exceeds 0.85, so 1e-6 is a defensive positivity guard.
const WILSON_HILFERTY_BASE_FLOOR: f64 = 1e-6;

/// Converts a small count to `f64` without lossy `usize as f64` casts (`u32::MAX` saturates cleanly).
fn count_f64(count: usize) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}

/// 5th percentile of the chi-squared distribution for `df >= 1`.
pub(super) fn chi2_lower_05(df: usize) -> f64 {
    if df == 0 {
        return CHI2_LOWER_05[0];
    }
    if let Some(&exact) = CHI2_LOWER_05.get(df - 1) {
        return exact;
    }
    // Wilson-Hilferty cube-root approximation for df > 30 [r: Wilson & Hilferty 1931; Abramowitz & Stegun §26.4.17].
    let v = count_f64(df);
    let term = 2.0 / (9.0 * v);
    let base = (1.0 - term - Z_95 * term.sqrt()).max(WILSON_HILFERTY_BASE_FLOOR);
    v * base * base * base
}

/// One-sided 95th percentile of Student's t distribution for `df >= 1`.
pub(super) fn student_t_95(df: usize) -> f64 {
    if df == 0 {
        return STUDENT_T_95[0];
    }
    if let Some(&exact) = STUDENT_T_95.get(df - 1) {
        return exact;
    }
    // Cornish-Fisher expansion for Student's t at df > 30.
    let v = count_f64(df);
    let z = Z_95;
    let z2 = z * z;
    let g1 = (z2 * z + z) / (4.0 * v);
    let g2 = (5.0 * z2 * z2 * z + 16.0 * z2 * z + 3.0 * z) / (96.0 * v * v);
    z + g1 + g2
}

/// Median of a non-empty slice of positive finite values, sorting via `crate::sort::by` and `f64::total_cmp` (R5).
pub(super) fn median_positive(values: &[PositiveScore]) -> Option<PositiveScore> {
    if values.is_empty() {
        return None;
    }
    let mut sorted: Vec<f64> = values.iter().map(|s| s.get()).collect();
    sort::by(&mut sorted, f64::total_cmp);
    let mid = sorted.len() / 2;
    let raw = if sorted.len().is_multiple_of(2) {
        let lo = sorted.get(mid.saturating_sub(1)).copied()?;
        let hi = sorted.get(mid).copied()?;
        // Avoids overflow to +inf when `lo` and `hi` are near `f64::MAX` (R4).
        lo + 0.5 * (hi - lo)
    } else {
        sorted.get(mid).copied()?
    };
    PositiveScore::new(raw).ok()
}

/// Self-measured relative evaluation noise from repeated true evaluations of content-hashed snapshots
/// (`arXiv:2610.17184`, Appendix A.1).
///
/// Pools residuals of `ln(f)` across every snapshot evaluated at least twice, computes the 95 % upper confidence bound
/// on the standard deviation via `sqrt(SS / chi2_{0.05, df})`, and applies `min_separation` as the minimum resolved
/// pair gap.
pub(super) fn pooled_log_noise(groups: &[&[PositiveScore]], min_separation: f64) -> NoiseEstimate {
    let mut ss = 0.0_f64;
    let mut df = 0_usize;
    let mut repeated_snapshots = 0_usize;

    for &samples in groups {
        if samples.len() < 2 {
            continue;
        }
        repeated_snapshots = repeated_snapshots.saturating_add(1);
        let n = count_f64(samples.len());
        let mean_log = samples.iter().map(|s| s.get().ln()).sum::<f64>() / n;
        for sample in samples {
            let resid = sample.get().ln() - mean_log;
            ss += resid * resid;
        }
        df = df.saturating_add(samples.len().saturating_sub(1));
    }

    if df == 0 {
        return NoiseEstimate::Unmeasured;
    }

    let sigma_hat = (ss / chi2_lower_05(df)).sqrt();
    let effective_separation = (2.0 * sigma_hat).max(min_separation);
    NoiseEstimate::Measured {
        sigma_hat,
        effective_separation,
        df,
        repeated_snapshots,
    }
}

/// Summary of restricted Kendall's tau over noise-resolved pairs (`arXiv:2610.17184`, Eq. 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct KendallSummary {
    /// Distinct states participating in at least one noise-resolved pair.
    pub(super) resolved_states: usize,
    /// Total noise-resolved unordered pairs `(i, j)` with `|f_i - f_j| > separation * mean(f_i, f_j)`.
    pub(super) resolved_pairs: usize,
    /// Resolved pairs where `g_T` orders the pair the same way as `f`.
    pub(super) concordant: usize,
    /// Resolved pairs where `g_T` orders the pair opposite to `f`.
    pub(super) discordant: usize,
    /// Restricted Kendall's tau `(n_c - n_d) / (n_c + n_d)`, or `None` when every resolved pair is tied under `g_T`.
    pub(super) tau: Option<f64>,
}

/// Computes restricted Kendall's tau over pairs whose true scores differ by more than `separation * mean(f_i, f_j)`,
/// excluding pairs tied under `yardstick_scores` (`arXiv:2610.17184`, Eq. 1).
pub(super) fn restricted_kendall(
    true_scores: &[f64],
    yardstick_scores: &[f64],
    separation: f64,
) -> KendallSummary {
    let n = true_scores.len().min(yardstick_scores.len());
    let mut state_resolved = vec![false; n];
    let mut resolved_pairs = 0_usize;
    let mut concordant = 0_usize;
    let mut discordant = 0_usize;

    for i in 0..n {
        let (Some(&fi), Some(&gi)) = (true_scores.get(i), yardstick_scores.get(i)) else {
            continue;
        };
        for j in (i + 1)..n {
            let (Some(&fj), Some(&gj)) = (true_scores.get(j), yardstick_scores.get(j)) else {
                continue;
            };
            let mean_f = 0.5 * (fi + fj);
            if (fi - fj).abs() <= separation * mean_f {
                continue;
            }
            resolved_pairs = resolved_pairs.saturating_add(1);
            if let Some(slot) = state_resolved.get_mut(i) {
                *slot = true;
            }
            if let Some(slot) = state_resolved.get_mut(j) {
                *slot = true;
            }
            match gi.total_cmp(&gj) {
                Ordering::Equal => {}
                y_ord @ (Ordering::Less | Ordering::Greater) => {
                    if fi.total_cmp(&fj) == y_ord {
                        concordant = concordant.saturating_add(1);
                    } else {
                        discordant = discordant.saturating_add(1);
                    }
                }
            }
        }
    }

    let resolved_states = state_resolved.iter().filter(|&&flag| flag).count();
    let untied = concordant.saturating_add(discordant);
    let tau = if untied == 0 {
        None
    } else {
        Some((count_f64(concordant) - count_f64(discordant)) / count_f64(untied))
    };

    KendallSummary {
        resolved_states,
        resolved_pairs,
        concordant,
        discordant,
        tau,
    }
}

/// Precomputed resolved-pair mask so permutation tests evaluate only resolved pairs without rechecking noise bounds.
fn resolved_edge_list(true_scores: &[f64], separation: f64) -> Vec<(usize, usize, Ordering)> {
    let n = true_scores.len();
    let mut edges = Vec::new();
    for i in 0..n {
        let Some(&fi) = true_scores.get(i) else {
            continue;
        };
        for j in (i + 1)..n {
            let Some(&fj) = true_scores.get(j) else {
                continue;
            };
            let mean_f = 0.5 * (fi + fj);
            if (fi - fj).abs() > separation * mean_f {
                edges.push((i, j, fi.total_cmp(&fj)));
            }
        }
    }
    edges
}

/// Evaluates restricted Kendall's tau on precomputed resolved edges for a permuted `yardstick_scores` slice.
fn tau_on_edges(edges: &[(usize, usize, Ordering)], yardstick_scores: &[f64]) -> Option<f64> {
    let mut concordant = 0_usize;
    let mut discordant = 0_usize;
    for &(i, j, f_ord) in edges {
        let (Some(&gi), Some(&gj)) = (yardstick_scores.get(i), yardstick_scores.get(j)) else {
            continue;
        };
        match gi.total_cmp(&gj) {
            Ordering::Equal => {}
            g_ord if g_ord == f_ord => concordant = concordant.saturating_add(1),
            Ordering::Less | Ordering::Greater => discordant = discordant.saturating_add(1),
        }
    }
    let untied = concordant.saturating_add(discordant);
    if untied == 0 {
        None
    } else {
        Some((count_f64(concordant) - count_f64(discordant)) / count_f64(untied))
    }
}

/// Deterministic `SplitMix64` generator for Monte Carlo permutation testing (R18, R42; zero `rand` dependency).
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_bound(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        let bound_u64 = u64::try_from(bound).unwrap_or(u64::MAX);
        let picked = self.next_u64() % bound_u64;
        usize::try_from(picked).unwrap_or(0)
    }
}

/// One-sided permutation p-values `(p_pos, p_neg)` for restricted Kendall's tau (`arXiv:2610.17184`, Appendix A.1).
///
/// Uses exact iterative Heap's algorithm when `n <= EXACT_PERM_MAX_STATES` (`7! = 5,040`) and deterministic
/// `SplitMix64` Fisher-Yates Monte Carlo with `(1 + hits) / (1 + samples)` when `n > EXACT_PERM_MAX_STATES`.
pub(super) fn permutation_p_values(
    true_scores: &[f64],
    yardstick_scores: &[f64],
    separation: f64,
    observed_tau: f64,
    mc_samples: usize,
    seed: u64,
) -> (f64, f64) {
    let n = true_scores.len().min(yardstick_scores.len());
    let edges = resolved_edge_list(true_scores.get(..n).unwrap_or(&[]), separation);
    if n < 2 || edges.is_empty() {
        return (1.0, 1.0);
    }

    let mut perm: Vec<f64> = yardstick_scores.get(..n).unwrap_or(&[]).to_vec();
    if n <= EXACT_PERM_MAX_STATES {
        exact_permutation_p_values(&edges, &mut perm, observed_tau)
    } else {
        mc_permutation_p_values(&edges, &mut perm, observed_tau, mc_samples, seed)
    }
}

/// Exact iterative Heap's enumeration over all `n!` permutations of `perm`.
fn exact_permutation_p_values(
    edges: &[(usize, usize, Ordering)],
    perm: &mut [f64],
    observed_tau: f64,
) -> (f64, f64) {
    let n = perm.len();
    let mut c = vec![0_usize; n];
    let mut total = 0_usize;
    let mut ge_hits = 0_usize;
    let mut le_hits = 0_usize;

    let mut tally = |slice: &[f64]| {
        total = total.saturating_add(1);
        if let Some(tau) = tau_on_edges(edges, slice) {
            if tau + TAU_EPS >= observed_tau {
                ge_hits = ge_hits.saturating_add(1);
            }
            if tau - TAU_EPS <= observed_tau {
                le_hits = le_hits.saturating_add(1);
            }
        }
    };

    tally(perm);
    let mut i = 1_usize;
    while i < n {
        let ci = c.get(i).copied().unwrap_or(0);
        if ci < i {
            let swap_idx = if i.is_multiple_of(2) { 0 } else { ci };
            perm.swap(swap_idx, i);
            tally(perm);
            if let Some(slot) = c.get_mut(i) {
                *slot = ci.saturating_add(1);
            }
            i = 1;
        } else {
            if let Some(slot) = c.get_mut(i) {
                *slot = 0;
            }
            i = i.saturating_add(1);
        }
    }

    if total == 0 {
        return (1.0, 1.0);
    }
    let denom = count_f64(total);
    (count_f64(ge_hits) / denom, count_f64(le_hits) / denom)
}

/// Deterministic Monte Carlo permutation p-values using Phipson-Smyth `(1 + hits) / (1 + samples)`.
fn mc_permutation_p_values(
    edges: &[(usize, usize, Ordering)],
    perm: &mut [f64],
    observed_tau: f64,
    mc_samples: usize,
    seed: u64,
) -> (f64, f64) {
    let samples = mc_samples.max(1);
    let mut rng = SplitMix64::new(seed);
    let mut ge_hits = 0_usize;
    let mut le_hits = 0_usize;
    let n = perm.len();

    for _ in 0..samples {
        for idx in (1..n).rev() {
            let j = rng.next_bound(idx.saturating_add(1));
            perm.swap(idx, j);
        }
        if let Some(tau) = tau_on_edges(edges, perm) {
            if tau + TAU_EPS >= observed_tau {
                ge_hits = ge_hits.saturating_add(1);
            }
            if tau - TAU_EPS <= observed_tau {
                le_hits = le_hits.saturating_add(1);
            }
        }
    }

    let denom = count_f64(samples.saturating_add(1));
    (
        count_f64(ge_hits.saturating_add(1)) / denom,
        count_f64(le_hits.saturating_add(1)) / denom,
    )
}

/// Computes the median and one-sided 95 % Student-t lower confidence bound for one candidate's repeated true
/// evaluations (`arXiv:2610.17184`, §3 Scoring).
pub(super) fn candidate_bound(
    snapshot: SnapshotHash,
    samples: &[PositiveScore],
) -> Option<CandidateBound> {
    let median = median_positive(samples)?;
    let count = samples.len();
    let mean = samples.iter().map(|s| s.get()).sum::<f64>() / count_f64(count);
    let confidence = if count < 2 {
        CandidateConfidence::SingleSample
    } else {
        let df = count.saturating_sub(1);
        let var = samples
            .iter()
            .map(|s| {
                let d = s.get() - mean;
                d * d
            })
            .sum::<f64>()
            / count_f64(df);
        let sd = var.sqrt();
        let se = sd / count_f64(count).sqrt();
        let lcb = mean - student_t_95(df) * se;
        CandidateConfidence::StudentT95 {
            std_dev: sd,
            lower_confidence_bound: lcb,
        }
    };

    Some(CandidateBound {
        snapshot,
        samples: count,
        median,
        mean,
        confidence,
    })
}
