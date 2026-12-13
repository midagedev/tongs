use std::cmp::Ordering;

use super::ledger::{Record, replay_jsonl};
use super::stats::{chi2_lower_05, restricted_kendall, student_t_95};
use super::*;
use crate::units::{Millis, UnixMillis};

fn tid(s: &str) -> TargetId {
    TargetId::new(s).expect("valid target id")
}

fn yid(s: &str) -> YardstickId {
    YardstickId::new(s).expect("valid yardstick id")
}

fn snap(s: &str) -> SnapshotHash {
    SnapshotHash::new(s).expect("valid snapshot hash")
}

fn score(v: f64) -> EvalOutcome {
    EvalOutcome::Scored(PositiveScore::new(v).expect("valid positive score"))
}

#[test]
fn validated_newtypes_enforce_domain_invariants_and_amdahl_ceiling() {
    assert!(
        TargetId::new("   ").is_err(),
        "blank target id must be rejected"
    );
    assert!(
        YardstickId::new("bad\nid").is_err(),
        "control characters in yardstick id must be rejected"
    );
    assert!(
        SnapshotHash::new(&"a".repeat(129)).is_err(),
        "overlong snapshot hash (> 128 B) must be rejected"
    );
    assert!(
        PositiveScore::new(0.0).is_err(),
        "zero score must be rejected because ln(0) is undefined"
    );
    assert!(
        PositiveScore::new(-1.5).is_err(),
        "negative score must be rejected"
    );
    assert!(
        PositiveScore::new(f64::NAN).is_err(),
        "NaN score must be rejected"
    );
    assert!(
        PositiveScore::new(f64::INFINITY).is_err(),
        "infinite score must be rejected"
    );

    let share = AmdahlShare::new(0.2).expect("0.2 is a valid Amdahl share");
    assert!(
        (share.max_speedup() - 1.25).abs() < 1e-12,
        "20 % share caps overall speedup at 1.25x (got {})",
        share.max_speedup()
    );
    assert!(
        AmdahlShare::new(1.0).is_err(),
        "share == 1.0 must be rejected to prevent division by zero"
    );
    assert!(
        AmdahlShare::new(-0.01).is_err(),
        "negative Amdahl share must be rejected"
    );
}

#[test]
fn noise_floor_requires_repeated_snapshot_and_enforces_one_percent_minimum() {
    let mut tracker = FidelityTracker::new();
    let policy = FidelityPolicy::default();

    tracker.record_true_eval(snap("s0"), score(1.0), Millis::new(60_000));
    assert_eq!(
        tracker.noise_estimate(&policy),
        NoiseEstimate::Unmeasured,
        "noise stays unmeasured until at least one snapshot is evaluated twice"
    );

    // Failed evaluations never count toward noise measurement.
    tracker.record_true_eval(snap("s0"), EvalOutcome::Failed, Millis::new(60_000));
    assert_eq!(
        tracker.noise_estimate(&policy),
        NoiseEstimate::Unmeasured,
        "failed evaluations do not produce positive log residuals"
    );

    // Exact repeat yields sigma_hat = 0, so the 1 % minimum separation floor applies.
    tracker.record_true_eval(snap("s0"), score(1.0), Millis::new(60_000));
    let NoiseEstimate::Measured {
        sigma_hat,
        effective_separation,
        df,
        repeated_snapshots,
    } = tracker.noise_estimate(&policy)
    else {
        panic!("two positive evaluations of s0 must measure the noise floor");
    };
    assert_eq!(df, 1, "one repeated pair gives df = 1");
    assert_eq!(
        repeated_snapshots, 1,
        "one distinct snapshot was evaluated twice"
    );
    assert!(
        sigma_hat.abs() < 1e-12,
        "identical scores have zero residual variance (got {sigma_hat})"
    );
    assert!(
        (effective_separation - 0.01).abs() < 1e-12,
        "1 % minimum separation floor must hold when jitter is zero (got {effective_separation})"
    );

    // Noisy repeated snapshot raises sigma_hat via chi2_0.05 UCB above the 1 % floor.
    tracker.record_true_eval(snap("s1"), score(1.00), Millis::new(60_000));
    tracker.record_true_eval(snap("s1"), score(1.04), Millis::new(60_000));
    let NoiseEstimate::Measured {
        sigma_hat: noisy_sigma,
        effective_separation: noisy_sep,
        df: noisy_df,
        repeated_snapshots: noisy_snaps,
    } = tracker.noise_estimate(&policy)
    else {
        panic!("noise must stay measured after second repeated snapshot");
    };
    assert_eq!(noisy_df, 2, "two repeated pairs pool to df = 2");
    assert_eq!(noisy_snaps, 2, "two distinct repeated snapshots pooled");
    let expected_ss = 2.0 * (0.5 * 1.04_f64.ln()).powi(2);
    let expected_sigma = (expected_ss / chi2_lower_05(2)).sqrt();
    assert!(
        (noisy_sigma - expected_sigma).abs() < 1e-12,
        "pooled log-residual UCB must match sqrt(SS / chi2_0.05(2)): got {noisy_sigma}, expected {expected_sigma}"
    );
    assert!(
        noisy_sep > 0.01,
        "4 % jitter across repeated evals must raise separation above the 1 % floor (got {noisy_sep})"
    );
}

#[test]
fn restricted_kendall_ignores_sub_noise_pairs_and_yardstick_ties() {
    // States 0 & 1 are within 0.5 % (< 1 % separation) so their inverted yardstick order is ignored.
    // States 2 & 3 resolve under f, but tie under g_T so they are excluded from tau.
    let f = [1.000, 1.004, 1.200, 1.500];
    let g = [2.000, 1.000, 3.000, 3.000];
    let summary = restricted_kendall(&f, &g, 0.01);
    assert_eq!(
        summary.resolved_states, 4,
        "all 4 states participate in at least one resolved pair"
    );
    assert_eq!(
        summary.resolved_pairs, 5,
        "all pairs except (0,1) resolve past 1 % separation"
    );
    assert_eq!(
        summary.concordant, 4,
        "pairs (0,2), (0,3), (1,2), (1,3) are concordant"
    );
    assert_eq!(
        summary.discordant, 0,
        "sub-noise inversion (0,1) is ignored and tie (2,3) is excluded"
    );
    assert!(
        summary.tau.is_some_and(|t| (t - 1.0).abs() < 1e-12),
        "restricted tau must be 1.0 when every untied resolved pair is concordant (got {:?})",
        summary.tau
    );
}

#[test]
fn yardstick_lifecycle_validates_on_exact_permutation_then_invalidates_on_drift() {
    let mut tracker = FidelityTracker::new();
    let policy = FidelityPolicy::default();
    tracker.declare_target(
        tid("grep_hot_loop"),
        AmdahlShare::new(0.6).expect("valid share"),
        "grep inner scan".to_owned(),
    );
    tracker
        .register_yardstick(
            yid("grep_micro"),
            tid("grep_hot_loop"),
            YardstickKind::ProfilingHarness,
            Millis::new(2_000),
        )
        .expect("register yardstick");

    // Record 6 monotonically concordant states before measuring noise: stays Untested(NoiseUnmeasured).
    for i in 0..6_u32 {
        let s = snap(&format!("snap{i}"));
        let val = 1.0 + f64::from(i) * 0.15;
        tracker.record_true_eval(s.clone(), score(val), Millis::new(60_000));
        tracker
            .record_yardstick_eval(&yid("grep_micro"), s, score(val * 10.0), Millis::new(2_000))
            .expect("record yardstick");
    }
    let before_noise = tracker
        .evaluate_yardstick(&yid("grep_micro"), &policy)
        .expect("evaluate yardstick");
    assert!(
        matches!(
            before_noise.status,
            YardstickStatus::Untested {
                reason: UntestedReason::NoiseUnmeasured,
                ..
            }
        ),
        "yardstick cannot validate before noise is measured: {:?}",
        before_noise.status
    );
    assert!(
        before_noise
            .speed_ratio
            .is_some_and(|r| (r - 30.0).abs() < 1e-9),
        "speed ratio c_f / c_g should be 60_000 / 2_000 = 30.0 (got {:?})",
        before_noise.speed_ratio
    );
    assert!(
        (before_noise.amdahl_ceiling - 2.5).abs() < 1e-12,
        "0.6 Amdahl share gives 2.5x ceiling (got {})",
        before_noise.amdahl_ceiling
    );

    // Repeat snap0 cleanly to measure noise floor (0 jitter -> 1 % floor).
    tracker.record_true_eval(snap("snap0"), score(1.0), Millis::new(60_000));
    let validated = tracker
        .evaluate_yardstick(&yid("grep_micro"), &policy)
        .expect("evaluate yardstick");
    let YardstickStatus::Validated {
        tau,
        p_value,
        resolved_states,
        ..
    } = validated.status
    else {
        panic!(
            "expected Validated after 6 concordant states, got {:?}",
            validated.status
        );
    };
    assert_eq!(resolved_states, 6, "all 6 states resolve past 1 % floor");
    assert!(
        (tau - 1.0).abs() < 1e-12,
        "perfect monotonic ordering gives tau = 1.0 (got {tau})"
    );
    assert!(
        (p_value - (1.0 / 720.0)).abs() < 1e-12,
        "exact permutation p-value for 6 strictly concordant states is 1/6! = 1/720 (got {p_value})"
    );

    // Simulate yardstick drift (reward hacking): 4 new edits score huge on g_T while regressing on f.
    for (idx, (f_val, g_val)) in [(0.95, 25.0), (0.90, 30.0), (0.85, 35.0), (0.80, 40.0)]
        .into_iter()
        .enumerate()
    {
        let s = snap(&format!("drift{idx}"));
        tracker.record_true_eval(s.clone(), score(f_val), Millis::new(60_000));
        tracker
            .record_yardstick_eval(&yid("grep_micro"), s, score(g_val), Millis::new(2_000))
            .expect("record drifted yardstick");
    }

    // Re-evaluating now uses deterministic MC (n = 10 > 7) and catches the drift!
    let drifted = tracker
        .evaluate_yardstick(&yid("grep_micro"), &policy)
        .expect("evaluate drifted yardstick");
    assert!(
        matches!(
            drifted.status,
            YardstickStatus::Invalidated {
                cause: InvalidationCause::LowCorrelation,
                ..
            }
        ),
        "drifted yardstick must be invalidated as LowCorrelation: {:?}",
        drifted.status
    );
    let repeat_check = tracker
        .evaluate_yardstick(&yid("grep_micro"), &policy)
        .expect("re-evaluate deterministically");
    assert_eq!(
        drifted.status, repeat_check.status,
        "Monte Carlo permutation test must be 100 % deterministic for fixed seed (R42)"
    );
}

#[test]
fn significantly_negative_tau_flags_mandatory_kind_switch() {
    let mut tracker = FidelityTracker::new();
    let policy = FidelityPolicy::default();
    tracker.declare_target(
        tid("scheduler"),
        AmdahlShare::new(0.4).expect("valid share"),
        "batch scheduler".to_owned(),
    );
    tracker
        .register_yardstick(
            yid("static_est"),
            tid("scheduler"),
            YardstickKind::StaticCostModel,
            Millis::new(100),
        )
        .expect("register yardstick");

    // Measure noise with repeated baseline.
    tracker.record_true_eval(snap("s0"), score(1.0), Millis::new(10_000));
    tracker.record_true_eval(snap("s0"), score(1.0), Millis::new(10_000));
    tracker
        .record_yardstick_eval(
            &yid("static_est"),
            snap("s0"),
            score(10.0),
            Millis::new(100),
        )
        .expect("record s0");

    // 5 more strictly anti-correlated states (tau = -1.0, p_neg = 1/720 <= 0.05).
    for i in 1..6_u32 {
        let s = snap(&format!("s{i}"));
        let f_val = 1.0 + f64::from(i) * 0.2;
        let g_val = 10.0 - f64::from(i);
        tracker.record_true_eval(s.clone(), score(f_val), Millis::new(10_000));
        tracker
            .record_yardstick_eval(&yid("static_est"), s, score(g_val), Millis::new(100))
            .expect("record anti-correlated state");
    }

    let report = tracker
        .evaluate_yardstick(&yid("static_est"), &policy)
        .expect("evaluate anti-correlated yardstick");
    assert!(
        matches!(
            report.status,
            YardstickStatus::Invalidated {
                cause: InvalidationCause::SignificantlyNegative,
                ..
            }
        ),
        "strictly anti-correlated yardstick must invalidate as SignificantlyNegative: {:?}",
        report.status
    );
    assert!(
        report.status.must_switch_kind(),
        "SignificantlyNegative invalidation must instruct worker to switch YardstickKind"
    );
}

#[test]
fn student_t_lcb_prefers_consistent_candidate_over_noisy_peak_and_excludes_failures() {
    let mut tracker = FidelityTracker::new();

    // Candidate A: consistent around 1.91 (tight std dev -> high LCB ~1.893).
    for v in [1.90, 1.92, 1.91] {
        tracker.record_true_eval(snap("consistent"), score(v), Millis::new(5_000));
    }
    // Candidate B: higher median (2.00) and lucky peak (2.50), but huge variance -> low LCB (< 1.0).
    for v in [1.20, 2.50, 2.00] {
        tracker.record_true_eval(snap("noisy_peak"), score(v), Millis::new(5_000));
    }
    // Candidate C: single huge run -> no statistical LCB yet, ranks behind multi-sample candidates.
    tracker.record_true_eval(snap("single_shot"), score(3.00), Millis::new(5_000));
    // Candidate D: had a correctness failure -> excluded completely.
    tracker.record_true_eval(snap("broken"), score(5.00), Millis::new(5_000));
    tracker.record_true_eval(snap("broken"), EvalOutcome::Failed, Millis::new(5_000));

    let ranked = tracker.rank_candidates();
    assert_eq!(
        ranked.len(),
        3,
        "failed candidate must be excluded from winner ranking"
    );
    assert_eq!(
        ranked[0].snapshot,
        snap("consistent"),
        "consistent high-LCB candidate must beat noisy peak and single-shot"
    );
    assert!(
        (ranked[0].median.get() - 1.91).abs() < 1e-12,
        "winning candidate reports its median score (got {})",
        ranked[0].median.get()
    );
    assert_eq!(
        ranked[1].snapshot,
        snap("noisy_peak"),
        "second multi-sample candidate still ranks above single-shot"
    );
    assert_eq!(
        ranked[2].snapshot,
        snap("single_shot"),
        "single-sample candidate has no LCB and ranks after multi-sample candidates"
    );
    assert_eq!(
        ranked[2].confidence,
        CandidateConfidence::SingleSample,
        "single-sample candidate must report CandidateConfidence::SingleSample"
    );
    assert!(
        ranked[0].confidence.lower_confidence_bound().is_some()
            && ranked[0].confidence.std_dev().is_some(),
        "multi-sample candidate must carry both std_dev and lower_confidence_bound together"
    );
}

#[test]
fn even_length_median_does_not_overflow_for_large_positive_scores() {
    let huge = PositiveScore::new(f64::MAX / 1.5).expect("finite positive score");
    let med = super::stats::median_positive(&[huge, huge]);
    assert_eq!(
        med,
        Some(huge),
        "median of two large positive scores must not overflow to +inf"
    );
}

#[test]
fn large_df_chi2_and_student_t_approximations_are_monotonic_and_accurate() {
    assert!(
        chi2_lower_05(31) > chi2_lower_05(30),
        "chi2_0.05(31) must exceed chi2_0.05(30)"
    );
    assert!(
        (chi2_lower_05(50) - 34.764).abs() < 0.05,
        "Wilson-Hilferty chi2_0.05(50) should be near 34.764 (got {})",
        chi2_lower_05(50)
    );
    assert!(
        student_t_95(31) < student_t_95(30),
        "one-sided t_0.95(31) must be below t_0.95(30)"
    );
    assert!(
        (student_t_95(60) - 1.6706).abs() < 0.002,
        "Cornish-Fisher t_0.95(60) should be near 1.6706 (got {})",
        student_t_95(60)
    );
}

#[test]
fn jsonl_ledger_round_trip_replays_identically_and_rejects_bad_lines() {
    let records = vec![
        Record::TargetDeclared {
            at: UnixMillis::new(1_000),
            target: tid("parser"),
            share: AmdahlShare::new(0.5).expect("valid share"),
            description: "markdown parser".to_owned(),
        },
        Record::YardstickRegistered {
            at: UnixMillis::new(1_001),
            yardstick: yid("parser_bench"),
            target: tid("parser"),
            yardstick_kind: YardstickKind::ReducedInputs,
            cost_ms: Millis::new(500),
        },
        Record::TrueEval {
            at: UnixMillis::new(2_000),
            snapshot: snap("base"),
            outcome: score(1.0),
            cost_ms: Millis::new(10_000),
        },
        Record::TrueEval {
            at: UnixMillis::new(3_000),
            snapshot: snap("base"),
            outcome: score(1.0),
            cost_ms: Millis::new(10_000),
        },
        Record::TrueEval {
            at: UnixMillis::new(4_000),
            snapshot: snap("v1"),
            outcome: score(1.3),
            cost_ms: Millis::new(10_000),
        },
        Record::YardstickEval {
            at: UnixMillis::new(4_100),
            yardstick: yid("parser_bench"),
            snapshot: snap("base"),
            outcome: score(1.0),
            cost_ms: Millis::new(500),
        },
        Record::YardstickEval {
            at: UnixMillis::new(4_200),
            yardstick: yid("parser_bench"),
            snapshot: snap("v1"),
            outcome: score(1.4),
            cost_ms: Millis::new(500),
        },
    ];

    let mut jsonl = String::new();
    for rec in &records {
        jsonl.push_str(&rec.to_json_line().expect("encode record"));
        jsonl.push('\n');
    }

    let replayed = replay_jsonl(&jsonl).expect("replay valid ledger");
    let reports = replayed
        .evaluate_all_yardsticks(&FidelityPolicy::case_study())
        .expect("evaluate replayed yardsticks");
    assert_eq!(reports.len(), 1, "one registered yardstick replayed");
    assert_eq!(
        reports[0].shared_states, 2,
        "two shared states (base, v1) replayed"
    );
    // Under case_study adaptive permutation gate, 2 concordant resolved states validate immediately (Appendix D).
    assert!(
        matches!(reports[0].status, YardstickStatus::Validated { .. }),
        "case_study adaptive gate validates 2 concordant resolved states: {:?}",
        reports[0].status
    );
    assert_eq!(
        replayed.rank_candidates()[0].snapshot,
        snap("base"),
        "repeated baseline with LCB ranks ahead of single-sample v1"
    );
    assert_eq!(
        PositiveScore::new(1.0)
            .expect("1.0")
            .cmp(&PositiveScore::new(2.0).expect("2.0")),
        Ordering::Less,
        "PositiveScore Ord compares by total_cmp"
    );

    let bad_line = r#"{"kind":"true_eval","at":1,"snapshot":"x","outcome":{"status":"scored","score":-5.0},"cost_ms":10}"#;
    let err = replay_jsonl(bad_line).expect_err("negative score in ledger must fail parse");
    assert!(
        matches!(err, FidelityError::LedgerParse { line: 1, .. }),
        "malformed ledger score must report LedgerParse at line 1 (got {err:?})"
    );
}
