//! Tests for the calibration + accuracy metrics module.

use cognition_decision::eval::{
    accuracy, brier, differential, ece, mce, reliability_bins, CalibrationReport,
    DifferentialSample, EvalSample,
};
use cognition_decision::{DecisionError, Distribution};

fn dist(entries: &[(&str, f64)]) -> Distribution {
    Distribution::new(entries.iter().map(|(id, p)| ((*id).to_owned(), *p)))
        .expect("valid distribution")
}

fn sample(entries: &[(&str, f64)], truth: &str) -> EvalSample {
    EvalSample::new(dist(entries), truth)
}

#[test]
fn accuracy_is_argmax_hit_rate() {
    let s = vec![
        sample(&[("a", 0.7), ("b", 0.3)], "a"), // hit
        sample(&[("a", 0.4), ("b", 0.6)], "a"), // miss (argmax=b)
        sample(&[("a", 0.9), ("b", 0.1)], "a"), // hit
        sample(&[("a", 0.2), ("b", 0.8)], "b"), // hit
    ];
    assert!((accuracy(&s) - 0.75).abs() < 1e-9);
}

#[test]
fn brier_is_zero_on_perfect_prediction() {
    let s = vec![
        sample(&[("a", 1.0), ("b", 0.0)], "a"),
        sample(&[("a", 0.0), ("b", 1.0)], "b"),
    ];
    assert!(brier(&s).unwrap() < 1e-9);
}

#[test]
fn brier_is_two_on_max_confident_wrong_two_class() {
    // Confidently wrong: p(a)=1, truth=b → each sample
    // contributes (1-0)^2 + (0-1)^2 = 2.
    let s = vec![sample(&[("a", 1.0), ("b", 0.0)], "b")];
    assert!((brier(&s).unwrap() - 2.0).abs() < 1e-9);
}

#[test]
fn brier_rejects_truth_not_in_distribution() {
    let s = vec![sample(&[("a", 1.0), ("b", 0.0)], "z")];
    let err = brier(&s).unwrap_err();
    assert!(matches!(err, DecisionError::InvalidDistribution(_)));
}

#[test]
fn ece_is_zero_when_confidence_matches_accuracy_bucket() {
    // 10 samples at confidence 0.9 in top-1, 9 of which are
    // correct → bin 8 (0.8..0.9] has count=10, avg_conf=0.9,
    // accuracy=0.9 → ECE=0.
    let mut s = Vec::new();
    for _ in 0..9 {
        s.push(sample(&[("a", 0.9), ("b", 0.1)], "a"));
    }
    for _ in 0..1 {
        s.push(sample(&[("a", 0.9), ("b", 0.1)], "b"));
    }
    let e = ece(&s, 10).unwrap();
    assert!(e < 1e-9, "expected ECE=0, got {e}");
}

#[test]
fn ece_penalizes_overconfidence() {
    // All samples claim p(a)=0.99 but only half are actually a.
    let mut s = Vec::new();
    for _ in 0..5 {
        s.push(sample(&[("a", 0.99), ("b", 0.01)], "a"));
    }
    for _ in 0..5 {
        s.push(sample(&[("a", 0.99), ("b", 0.01)], "b"));
    }
    let e = ece(&s, 10).unwrap();
    // Bin: count=10, avg_conf=0.99, accuracy=0.5 → |0.5 - 0.99| = 0.49.
    assert!((e - 0.49).abs() < 1e-9, "got {e}");
}

#[test]
fn mce_is_worst_bucket_gap() {
    // Two buckets:
    //   0.9 confident, correct half the time  → gap = 0.4
    //   0.6 confident, correct 60% of the time → gap ≈ 0
    let mut s = Vec::new();
    for _ in 0..5 {
        s.push(sample(&[("a", 0.9), ("b", 0.1)], "a"));
    }
    for _ in 0..5 {
        s.push(sample(&[("a", 0.9), ("b", 0.1)], "b"));
    }
    for _ in 0..6 {
        s.push(sample(&[("a", 0.6), ("b", 0.4)], "a"));
    }
    for _ in 0..4 {
        s.push(sample(&[("a", 0.6), ("b", 0.4)], "b"));
    }
    let m = mce(&s, 10).unwrap();
    assert!((m - 0.4).abs() < 1e-9, "got {m}");
}

#[test]
fn reliability_bins_edge_case_top_p_equals_one() {
    // p=1.0 must land in the last bin (n_bins-1), not out of range.
    let s = vec![sample(&[("a", 1.0), ("b", 0.0)], "a")];
    let bins = reliability_bins(&s, 10).unwrap();
    assert_eq!(bins.len(), 10);
    assert_eq!(bins[9].count, 1);
    assert!((bins[9].accuracy - 1.0).abs() < 1e-9);
    // Other bins are empty.
    for b in &bins[..9] {
        assert_eq!(b.count, 0);
    }
}

#[test]
fn reliability_bins_rejects_zero_bin_count() {
    let s = vec![sample(&[("a", 1.0)], "a")];
    let err = reliability_bins(&s, 0).unwrap_err();
    assert!(matches!(err, DecisionError::Backend(_)));
}

#[test]
fn empty_samples_give_zero_metrics() {
    assert_eq!(accuracy(&[]), 0.0);
    assert_eq!(brier(&[]).unwrap(), 0.0);
    assert_eq!(ece(&[], 10).unwrap(), 0.0);
    assert_eq!(mce(&[], 10).unwrap(), 0.0);
}

#[test]
fn calibration_report_computes_every_metric() {
    let s = vec![
        sample(&[("a", 0.9), ("b", 0.1)], "a"),
        sample(&[("a", 0.9), ("b", 0.1)], "b"),
        sample(&[("a", 0.4), ("b", 0.6)], "b"),
    ];
    let rep = CalibrationReport::compute(&s, 10).unwrap();
    assert_eq!(rep.n_samples, 3);
    // Two hits (sample 0 and 2 have correct argmax).
    assert!((rep.accuracy - 2.0 / 3.0).abs() < 1e-9);
    // Bins length matches request.
    assert_eq!(rep.bins.len(), 10);
    // Sanity: metrics are all finite and in reasonable range.
    assert!(rep.brier.is_finite() && rep.brier >= 0.0);
    assert!(rep.ece >= 0.0 && rep.ece <= 1.0);
    assert!(rep.mce >= rep.ece);
}

// ── differential (Phase 8) ──────────────────────────────────────────

#[test]
fn differential_empty_returns_zero_metrics() {
    let rep = differential(&[]).unwrap();
    assert_eq!(rep.n_samples, 0);
    assert_eq!(rep.top1_agreement, 0.0);
    assert_eq!(rep.mean_kl_divergence, 0.0);
    assert_eq!(rep.mean_l1_gap, 0.0);
    assert!(rep.accuracy_delta.is_none());
    assert!(rep.brier_delta.is_none());
}

#[test]
fn differential_identical_distributions_are_perfectly_aligned() {
    let d = dist(&[("a", 0.7), ("b", 0.3)]);
    let s = DifferentialSample::new(d.clone(), d.clone()).with_truth("a");
    let rep = differential(&[s]).unwrap();
    assert_eq!(rep.n_samples, 1);
    assert!((rep.top1_agreement - 1.0).abs() < 1e-9);
    assert!(rep.mean_kl_divergence.abs() < 1e-9);
    assert!(rep.mean_l1_gap.abs() < 1e-9);
    // Truth present: both models identical → zero deltas.
    assert!((rep.accuracy_delta.unwrap()).abs() < 1e-9);
    assert!((rep.brier_delta.unwrap()).abs() < 1e-9);
}

#[test]
fn differential_flipped_argmax_registers_disagreement() {
    // Candidate says "a", reference says "b"; truth is "a".
    let cand = dist(&[("a", 0.7), ("b", 0.3)]);
    let refr = dist(&[("a", 0.3), ("b", 0.7)]);
    let s = DifferentialSample::new(cand, refr).with_truth("a");
    let rep = differential(&[s]).unwrap();
    assert_eq!(rep.n_samples, 1);
    assert_eq!(rep.top1_agreement, 0.0);
    // L1 gap = |0.7-0.3| + |0.3-0.7| = 0.8.
    assert!((rep.mean_l1_gap - 0.8).abs() < 1e-9);
    // Candidate is correct, reference is wrong → +1.0 delta.
    assert!((rep.accuracy_delta.unwrap() - 1.0).abs() < 1e-9);
    // Reference has higher Brier → candidate is better,
    // brier_delta < 0.
    assert!(rep.brier_delta.unwrap() < 0.0);
}

#[test]
fn differential_rejects_mismatched_candidate_sets() {
    let cand = dist(&[("a", 0.5), ("b", 0.5)]);
    let refr = dist(&[("a", 0.5), ("c", 0.5)]);
    let s = DifferentialSample::new(cand, refr);
    let err = differential(&[s]).unwrap_err();
    match err {
        DecisionError::InvalidDistribution(m) => {
            assert!(m.contains("not in reference"), "got {m}");
        }
        other => panic!("expected InvalidDistribution, got {other:?}"),
    }
}

#[test]
fn differential_rejects_mismatched_lengths() {
    let cand = dist(&[("a", 1.0)]);
    let refr = dist(&[("a", 0.5), ("b", 0.5)]);
    let s = DifferentialSample::new(cand, refr);
    let err = differential(&[s]).unwrap_err();
    match err {
        DecisionError::InvalidDistribution(m) => {
            assert!(m.contains("length mismatch"), "got {m}");
        }
        other => panic!("expected InvalidDistribution, got {other:?}"),
    }
}

#[test]
fn differential_without_truth_still_reports_shape_metrics() {
    // No `true_id` supplied — accuracy_delta / brier_delta
    // both remain None, but the shape metrics (KL, L1,
    // top-1 agreement) are computed normally.
    let cand = dist(&[("a", 0.6), ("b", 0.4)]);
    let refr = dist(&[("a", 0.55), ("b", 0.45)]);
    let s = DifferentialSample::new(cand, refr);
    let rep = differential(&[s]).unwrap();
    assert_eq!(rep.n_samples, 1);
    // Both argmax to "a".
    assert_eq!(rep.top1_agreement, 1.0);
    assert!(rep.mean_l1_gap > 0.0);
    assert!(rep.accuracy_delta.is_none());
    assert!(rep.brier_delta.is_none());
}

#[test]
fn differential_kl_is_positive_infinity_when_reference_zeroes_out_candidate() {
    // Reference says p("a") = 0; candidate says p("a") > 0.
    // KL(candidate || reference) diverges — the finite
    // guard in `differential()` clamps `p_r` at
    // `f64::MIN_POSITIVE`, so the ln term goes to a very
    // large finite value.  The important assertion is that
    // the metric surfaces the divergence rather than
    // silently returning zero (which would look like
    // "perfect agreement" and mask a real signal).
    //
    // Using p_r = 0 exactly for one entry so the guard
    // path is exercised; the sample distributions still
    // sum to 1 (§11 invariant preserved).
    let cand = dist(&[("a", 0.6), ("b", 0.4)]);
    let refr = dist(&[("a", 0.0), ("b", 1.0)]);
    let s = DifferentialSample::new(cand, refr);
    let rep = differential(&[s]).unwrap();
    assert_eq!(rep.n_samples, 1);
    // Argmax on candidate is "a", on reference is "b" —
    // top-1 disagreement.
    assert_eq!(rep.top1_agreement, 0.0);
    // KL is dominated by the p_c * ln(p_c / MIN_POSITIVE)
    // term; must be large + finite (not NaN, not 0).
    assert!(
        rep.mean_kl_divergence.is_finite(),
        "expected finite KL, got {}",
        rep.mean_kl_divergence
    );
    assert!(
        rep.mean_kl_divergence > 100.0,
        "KL should diverge when reference zeroes out a candidate; got {}",
        rep.mean_kl_divergence
    );
}
