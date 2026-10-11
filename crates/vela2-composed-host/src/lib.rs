//! Drift-measurement surface for the vela2-decide lane.
//!
//! See the test harness (`tests/drift.rs`) for the running
//! bench against the mock host.  This library module only
//! exposes the drift-report shape + computation helpers so
//! the mock-driven test and the (future) real-model path
//! share the same arithmetic.

use anyhow::Result;

/// Per-qtype drift summary a bench run emits.
#[derive(Debug, Default, Clone)]
pub struct DriftReport {
    pub choice_p50: f32,
    pub choice_p95: f32,
    pub choice_max: f32,
    pub noul_p50: f32,
    pub noul_p95: f32,
    pub noul_max: f32,
    pub score_p50: f32,
    pub score_p95: f32,
    pub score_max: f32,
    pub set_threshold_flips: u32,
    pub fixtures_count: u32,
}

/// Compute P50 / P95 / max of a sample vector.
pub fn summarize(samples: &mut Vec<f32>) -> (f32, f32, f32) {
    if samples.is_empty() { return (0.0, 0.0, 0.0); }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = samples.len();
    let p = |q: f32| -> f32 {
        let idx = ((n - 1) as f32 * q).round() as usize;
        samples[idx]
    };
    (p(0.5), p(0.95), *samples.last().unwrap())
}

/// Elementwise L1 distance between two probability vectors.
/// Pads the shorter one with zeros (shouldn't happen for
/// matched inputs; defends against caller mistakes).
pub fn l1_cells(a: &[f32], b: &[f32]) -> Vec<f32> {
    let n = a.len().max(b.len());
    (0..n).map(|i| {
        let av = a.get(i).copied().unwrap_or(0.0);
        let bv = b.get(i).copied().unwrap_or(0.0);
        (av - bv).abs()
    }).collect()
}

/// Entry point for the real-model drift bench — gated on the
/// `with-real-model` feature.  Returns a specific error when
/// invoked without the sibling-repo wiring.
#[cfg(not(feature = "with-real-model"))]
pub fn run_real_model_drift_bench() -> Result<DriftReport> {
    anyhow::bail!(
        "real-model drift bench requires the `with-real-model` feature, \
         which pulls in the wasmos sibling repo's ORT satisfier + a \
         stringcheese tokenizer component.  The MOCK-backed drift bench \
         runs by default via `cargo test -p vela2-composed-host` \
         (see `tests/drift.rs`)."
    )
}

#[cfg(feature = "with-real-model")]
pub fn run_real_model_drift_bench() -> Result<DriftReport> {
    anyhow::bail!(
        "real-model drift bench: with-real-model feature on but the \
         linker wiring + model fetch haven't landed yet; this is the \
         stub placeholder for the follow-up arc."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_empty_is_zero() {
        let mut v: Vec<f32> = Vec::new();
        assert_eq!(summarize(&mut v), (0.0, 0.0, 0.0));
    }

    #[test]
    fn summarize_small_vector() {
        let mut v: Vec<f32> = vec![0.1, 0.2, 0.3, 0.4, 0.5];
        let (p50, p95, max) = summarize(&mut v);
        assert_eq!(p50, 0.3);
        assert_eq!(p95, 0.5);
        assert_eq!(max, 0.5);
    }

    #[test]
    fn l1_cells_zero_for_identical_vectors() {
        let a = vec![0.3, 0.4, 0.3];
        let b = vec![0.3, 0.4, 0.3];
        assert_eq!(l1_cells(&a, &b), vec![0.0, 0.0, 0.0]);
    }

    #[test]
    fn l1_cells_nonzero_for_different_vectors() {
        let a = vec![0.5, 0.5];
        let b = vec![0.3, 0.7];
        let got = l1_cells(&a, &b);
        assert!((got[0] - 0.2).abs() < 1e-5, "cell 0: {}", got[0]);
        assert!((got[1] - 0.2).abs() < 1e-5, "cell 1: {}", got[1]);
    }
}
