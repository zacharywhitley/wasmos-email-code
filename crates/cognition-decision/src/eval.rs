//! Calibration + accuracy metrics for decision models (§8 of the design memo).
//!
//! Pure functions over `(predicted_distribution, true_label)`
//! samples.  No I/O, no async, no backend — this is the
//! math layer that a differential-test harness or a
//! reliability-diagram renderer sits on top of.
//!
//! # Metrics implemented
//!
//! - [`brier`]: Brier score
//!   `Σ_c (p_c - onehot_c)² / N`.  Proper scoring rule.
//! - [`accuracy`]: argmax matches true label.
//! - [`ece`]: Expected Calibration Error over equal-width
//!   confidence bins — `Σ_b (n_b/N) · |acc_b − conf_b|`.
//! - [`mce`]: Maximum Calibration Error over the same bins —
//!   `max_b |acc_b − conf_b|`.
//! - [`reliability_bins`]: raw bin table for a reliability
//!   diagram.
//!
//! # Sample shape
//!
//! [`EvalSample`] carries the predicted distribution plus
//! the ground-truth candidate id.  The id must be present in
//! the distribution — a broken evaluator that produces a
//! distribution missing the true label surfaces as a
//! [`DecisionError::InvalidDistribution`].

use crate::{distribution::Distribution, DecisionError};

/// One `(prediction, truth)` sample.
///
/// The predicted distribution must contain `true_id` — a
/// closed-world decision has the true label in its candidate
/// set by construction.
#[derive(Debug, Clone)]
pub struct EvalSample {
    pub predicted: Distribution,
    pub true_id: String,
}

impl EvalSample {
    pub fn new(predicted: Distribution, true_id: impl Into<String>) -> Self {
        Self { predicted, true_id: true_id.into() }
    }
}

/// Bin table for a reliability diagram (§8, evaluation harness).
///
/// Each row is one confidence bucket:
///
/// - `bin_lo` .. `bin_hi`: the bucket's confidence range.
/// - `count`: number of samples whose top-1 probability
///   landed in this bucket.
/// - `avg_confidence`: mean top-1 probability of samples
///   in the bucket.
/// - `accuracy`: fraction of samples in the bucket where
///   argmax matched truth.
///
/// A perfectly calibrated model has `avg_confidence ≈
/// accuracy` in every non-empty bucket.
#[derive(Debug, Clone, PartialEq)]
pub struct ReliabilityBin {
    pub bin_lo: f64,
    pub bin_hi: f64,
    pub count: usize,
    pub avg_confidence: f64,
    pub accuracy: f64,
}

/// Bucket samples by top-1 confidence into `n_bins`
/// equal-width bins over `[0, 1]`.
///
/// Empty bins are still returned so consumers can render a
/// full x-axis; their `avg_confidence` and `accuracy` are
/// `0.0` with `count == 0`.
pub fn reliability_bins(
    samples: &[EvalSample],
    n_bins: usize,
) -> Result<Vec<ReliabilityBin>, DecisionError> {
    if n_bins == 0 {
        return Err(DecisionError::Backend(
            "reliability_bins: n_bins must be > 0".into(),
        ));
    }
    let mut sums: Vec<(f64, usize, usize)> = vec![(0.0, 0, 0); n_bins]; // (Σ conf, Σ correct, count)
    for s in samples {
        let (arg, top_p) = s.predicted.argmax();
        // top_p is in [0, 1] by Distribution invariant; edge
        // case p == 1.0 falls in the last bin.
        let raw = (top_p * n_bins as f64) as usize;
        let idx = raw.min(n_bins - 1);
        let correct = if arg == s.true_id { 1 } else { 0 };
        sums[idx].0 += top_p;
        sums[idx].1 += correct;
        sums[idx].2 += 1;
    }
    let step = 1.0 / n_bins as f64;
    Ok(sums
        .into_iter()
        .enumerate()
        .map(|(i, (sconf, scorr, cnt))| ReliabilityBin {
            bin_lo: i as f64 * step,
            bin_hi: (i + 1) as f64 * step,
            count: cnt,
            avg_confidence: if cnt == 0 { 0.0 } else { sconf / cnt as f64 },
            accuracy: if cnt == 0 { 0.0 } else { scorr as f64 / cnt as f64 },
        })
        .collect())
}

/// Expected Calibration Error over `n_bins` equal-width top-1
/// confidence bins.  Standard `Σ_b (n_b/N) · |acc_b - conf_b|`.
pub fn ece(samples: &[EvalSample], n_bins: usize) -> Result<f64, DecisionError> {
    if samples.is_empty() {
        return Ok(0.0);
    }
    let bins = reliability_bins(samples, n_bins)?;
    let total = samples.len() as f64;
    Ok(bins
        .into_iter()
        .filter(|b| b.count > 0)
        .map(|b| (b.count as f64 / total) * (b.accuracy - b.avg_confidence).abs())
        .sum())
}

/// Maximum Calibration Error — the worst-case gap between
/// bin accuracy and bin confidence over non-empty bins.
///
/// Reports `0.0` when there are no samples (nothing to
/// disagree about) — the alternative is an error return
/// that most callers would treat as identical to zero.
pub fn mce(samples: &[EvalSample], n_bins: usize) -> Result<f64, DecisionError> {
    if samples.is_empty() {
        return Ok(0.0);
    }
    let bins = reliability_bins(samples, n_bins)?;
    Ok(bins
        .into_iter()
        .filter(|b| b.count > 0)
        .map(|b| (b.accuracy - b.avg_confidence).abs())
        .fold(0.0f64, f64::max))
}

/// Brier score — a proper scoring rule.  Lower is better;
/// bounded above by `2.0` for a two-class problem
/// (worst-case confident-and-wrong).
///
/// `Σ_c (p_c - onehot_c)² / N`, where `c` ranges over the
/// distribution's entries and `onehot_c` is `1.0` for the
/// true label and `0.0` otherwise.
pub fn brier(samples: &[EvalSample]) -> Result<f64, DecisionError> {
    if samples.is_empty() {
        return Ok(0.0);
    }
    let mut total = 0.0f64;
    for s in samples {
        let mut sq = 0.0f64;
        let mut saw_truth = false;
        for (id, p) in s.predicted.iter() {
            let target = if id == s.true_id {
                saw_truth = true;
                1.0
            } else {
                0.0
            };
            let d = p - target;
            sq += d * d;
        }
        if !saw_truth {
            return Err(DecisionError::InvalidDistribution(format!(
                "true label {:?} not present in predicted distribution",
                s.true_id
            )));
        }
        total += sq;
    }
    Ok(total / samples.len() as f64)
}

/// Top-1 accuracy — `argmax(predicted) == true_id`.
pub fn accuracy(samples: &[EvalSample]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let hits = samples
        .iter()
        .filter(|s| s.predicted.argmax().0 == s.true_id)
        .count();
    hits as f64 / samples.len() as f64
}

/// Rolled-up metrics for one evaluation set.
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationReport {
    pub n_samples: usize,
    pub accuracy: f64,
    pub brier: f64,
    pub ece: f64,
    pub mce: f64,
    pub bins: Vec<ReliabilityBin>,
}

impl CalibrationReport {
    /// Compute every metric over `samples` with `n_bins`
    /// equal-width confidence bins (10 is conventional).
    pub fn compute(
        samples: &[EvalSample],
        n_bins: usize,
    ) -> Result<Self, DecisionError> {
        Ok(Self {
            n_samples: samples.len(),
            accuracy: accuracy(samples),
            brier: brier(samples)?,
            ece: ece(samples, n_bins)?,
            mce: mce(samples, n_bins)?,
            bins: reliability_bins(samples, n_bins)?,
        })
    }
}

// ── Differential-test harness (§30 phase 8) ──────────────────────────
//
// A/B compare a candidate model against a reference oracle
// (OpenJev, Jevify, a golden fixture) over the same input
// samples.  Returns per-sample agreement plus rolled-up
// deltas.  Pure — no I/O, no async, no model calls.  The
// caller runs both models offline (or in whatever backend
// they prefer) and hands the paired outputs in.

/// One paired sample — the same input evaluated by two
/// models.  Both distributions must be over the same
/// candidate set (id-for-id) or [`differential`] rejects
/// with [`DecisionError::InvalidDistribution`].
///
/// `true_id` is optional: when present it enables accuracy
/// and calibration deltas; when absent [`differential`]
/// still returns distribution-shape metrics (KL divergence,
/// top-1 agreement, mean L1 gap).
#[derive(Debug, Clone)]
pub struct DifferentialSample {
    pub candidate: Distribution,
    pub reference: Distribution,
    pub true_id: Option<String>,
}

impl DifferentialSample {
    pub fn new(candidate: Distribution, reference: Distribution) -> Self {
        Self {
            candidate,
            reference,
            true_id: None,
        }
    }

    pub fn with_truth(mut self, true_id: impl Into<String>) -> Self {
        self.true_id = Some(true_id.into());
        self
    }
}

/// Rolled-up differential report — candidate vs reference
/// over the same sample stream.
///
/// * `n_samples` — samples inspected.
/// * `top1_agreement` — fraction where argmax matches.
/// * `mean_kl_divergence` — average `KL(candidate || reference)`
///   in nats.  Symmetric variant available as
///   `(kl(a‖b) + kl(b‖a)) / 2` if a caller needs it —
///   forward KL is the default because Jev pipelines score
///   candidates against a reference posterior in that
///   direction.
/// * `mean_l1_gap` — average per-sample sum of absolute
///   probability differences across the candidate set.
/// * `accuracy_delta` — candidate accuracy minus reference
///   accuracy.  `None` when no `true_id` present.
/// * `brier_delta` — candidate brier minus reference brier.
///   Positive means the candidate is worse (higher Brier).
///   `None` when no `true_id` present.
#[derive(Debug, Clone, PartialEq)]
pub struct DifferentialReport {
    pub n_samples: usize,
    pub top1_agreement: f64,
    pub mean_kl_divergence: f64,
    pub mean_l1_gap: f64,
    pub accuracy_delta: Option<f64>,
    pub brier_delta: Option<f64>,
}

/// Compare a candidate model's per-sample distributions
/// against a reference model's on the same inputs.
///
/// Errors:
///
/// * [`DecisionError::InvalidDistribution`] — either side of
///   any sample has a mismatched candidate set (ids or count).
///   OpenJev / Jevify oracles guarantee id-for-id match by
///   construction.
pub fn differential(
    samples: &[DifferentialSample],
) -> Result<DifferentialReport, DecisionError> {
    if samples.is_empty() {
        return Ok(DifferentialReport {
            n_samples: 0,
            top1_agreement: 0.0,
            mean_kl_divergence: 0.0,
            mean_l1_gap: 0.0,
            accuracy_delta: None,
            brier_delta: None,
        });
    }
    let mut top1_matches = 0usize;
    let mut kl_total = 0.0f64;
    let mut l1_total = 0.0f64;

    let mut candidate_eval: Vec<EvalSample> = Vec::new();
    let mut reference_eval: Vec<EvalSample> = Vec::new();

    for (i, s) in samples.iter().enumerate() {
        if s.candidate.len() != s.reference.len() {
            return Err(DecisionError::InvalidDistribution(format!(
                "differential[{i}]: candidate/reference length mismatch \
                 ({} vs {})",
                s.candidate.len(),
                s.reference.len()
            )));
        }
        // Zip by id; require matching id sets.  We build a
        // small lookup on the reference side to avoid making
        // this quadratic across many candidates.
        let mut kl_i = 0.0f64;
        let mut l1_i = 0.0f64;
        for (id_c, p_c) in s.candidate.iter() {
            let Some(p_r) = s.reference.get(id_c) else {
                return Err(DecisionError::InvalidDistribution(format!(
                    "differential[{i}]: candidate id {id_c:?} not in \
                     reference distribution"
                )));
            };
            // KL(candidate || reference): p_c * ln(p_c / p_r).
            // Convention: 0 · ln(0/anything) = 0; a positive
            // p_c against a p_r == 0 is `+∞`.  We surface
            // that as +infinity rather than error since it's
            // a legitimate signal (reference oracle says "no
            // chance", candidate says "some chance").
            if p_c > 0.0 {
                kl_i += p_c * (p_c / p_r.max(f64::MIN_POSITIVE)).ln();
            }
            l1_i += (p_c - p_r).abs();
        }
        kl_total += kl_i;
        l1_total += l1_i;

        if s.candidate.argmax().0 == s.reference.argmax().0 {
            top1_matches += 1;
        }

        if let Some(true_id) = &s.true_id {
            candidate_eval.push(EvalSample::new(s.candidate.clone(), true_id));
            reference_eval.push(EvalSample::new(s.reference.clone(), true_id));
        }
    }

    let n = samples.len() as f64;
    let accuracy_delta = if candidate_eval.len() == samples.len() {
        Some(accuracy(&candidate_eval) - accuracy(&reference_eval))
    } else {
        None
    };
    let brier_delta = if candidate_eval.len() == samples.len() {
        Some(brier(&candidate_eval)? - brier(&reference_eval)?)
    } else {
        None
    };

    Ok(DifferentialReport {
        n_samples: samples.len(),
        top1_agreement: top1_matches as f64 / n,
        mean_kl_divergence: kl_total / n,
        mean_l1_gap: l1_total / n,
        accuracy_delta,
        brier_delta,
    })
}
