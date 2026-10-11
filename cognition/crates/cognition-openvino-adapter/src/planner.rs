//! Phase 7 opener — cross-engine benchmark storage + failure
//! memory + selection primitives per spec §65.7.
//!
//! # What this module is
//!
//! An in-memory `PerfDatabase` keyed by
//! `(engine_id, device, model_digest)` that records per-load
//! warm-inference latencies and hard failures. `pick_best`
//! chooses among candidates by median latency + blocklist
//! consultation.
//!
//! Designed as a Cognition-runtime-side helper: a planner
//! that owns a `PerfDatabase` records every generate's warm
//! p50 latency after a load succeeds, records EngineErrors
//! on failure, and consults both when picking the next
//! engine+device for a given model.
//!
//! # What this module is NOT
//!
//! - A persistent store — memory only. A production planner
//!   would swap this for a SQLite / xet-cas / cognition-store
//!   backend that survives process restart. The in-memory
//!   version is enough for a single-session Phase 7 proof.
//! - Cross-engine benchmark aggregation via the shared
//!   `cognition-llm::perfdb::PerfDatabase` shape (which is
//!   LLM-specific and expects different key columns). A
//!   future merge unifies the two; for now the OpenVINO
//!   adapter carries its own.
//! - A scheduling layer. `pick_best` returns the best
//!   candidate; actually driving the load / infer through it
//!   is the caller's job.
//!
//! # Wire shape
//!
//! ```text
//!   PerfDatabase
//!     .record(key, latency_ms)          — after a successful warm infer
//!     .record_failure(key, reason)      — after a hard EngineError
//!     .median_latency(&key) -> Option<f64>
//!     .is_blocklisted(&key) -> bool
//!     .pick_best(&candidates) -> Option<&PlannerKey>
//! ```

use std::collections::HashMap;

/// Composite key that identifies a specific (engine, device,
/// model) triple. Failures + successes both key against this.
///
/// `model_digest` is a stable content hash the caller
/// computes (SHA256 of the artifact bytes, typically). Two
/// loads of the same model on the same engine+device use
/// the same key.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PlannerKey {
    /// Engine identifier — matches
    /// [`cognition_id::RuntimeRequirement`]'s string form.
    pub engine_id: String,
    /// OpenVINO-style device string ("CPU", "GPU.0",
    /// "AUTO:GPU,CPU", ...). For non-OpenVINO engines the
    /// caller picks a stable naming convention.
    pub device: String,
    /// Content-addressed model identifier — typically
    /// `format!("sha256:{}", hex)` over the artifact bytes.
    pub model_digest: String,
}

/// One warm-inference latency sample.
#[derive(Clone, Copy, Debug)]
pub struct PerfSample {
    /// Warm p50 latency in milliseconds — the metric the
    /// planner sorts on.
    pub latency_ms: f64,
    /// Monotonic timestamp (nanoseconds) — the planner uses
    /// this to age out samples in a future eviction slice.
    /// Callers with no clock preference pass 0.
    pub timestamp_ns: u64,
}

/// In-memory cross-engine perf database + failure memory.
#[derive(Debug, Default)]
pub struct PerfDatabase {
    samples: HashMap<PlannerKey, Vec<PerfSample>>,
    /// Blocklist — engines that hard-failed a load / infer on
    /// this (engine, device, model). Cleared by
    /// [`Self::clear_failure`].
    failures: HashMap<PlannerKey, String>,
}

impl PerfDatabase {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a warm-inference latency sample for the given
    /// key. Appends to the ring; median stays cheap because
    /// caller-side sample counts stay small (a planner
    /// typically averages the last 5–20 samples per key).
    pub fn record(&mut self, key: PlannerKey, latency_ms: f64) {
        self.samples
            .entry(key)
            .or_default()
            .push(PerfSample {
                latency_ms,
                timestamp_ns: 0,
            });
    }

    /// Record a hard failure — engine won't take this key
    /// again until [`Self::clear_failure`] is called. `reason`
    /// is stored for diagnostic surfacing.
    pub fn record_failure(&mut self, key: PlannerKey, reason: impl Into<String>) {
        self.failures.insert(key, reason.into());
    }

    /// Undo a `record_failure` — allow this key to be
    /// picked again. Useful after a driver upgrade / hardware
    /// change invalidates the prior failure.
    pub fn clear_failure(&mut self, key: &PlannerKey) {
        self.failures.remove(key);
    }

    /// True iff `record_failure` was called for this key and
    /// not cleared.
    pub fn is_blocklisted(&self, key: &PlannerKey) -> bool {
        self.failures.contains_key(key)
    }

    /// Diagnostic reason for a blocklist entry, if any.
    pub fn failure_reason(&self, key: &PlannerKey) -> Option<&str> {
        self.failures.get(key).map(String::as_str)
    }

    /// Median latency across the recorded samples for `key`.
    /// `None` when no samples exist.
    pub fn median_latency(&self, key: &PlannerKey) -> Option<f64> {
        let s = self.samples.get(key)?;
        if s.is_empty() {
            return None;
        }
        let mut v: Vec<f64> = s.iter().map(|x| x.latency_ms).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mid = v.len() / 2;
        Some(if v.len() % 2 == 0 {
            (v[mid - 1] + v[mid]) / 2.0
        } else {
            v[mid]
        })
    }

    /// Number of samples recorded for the key. Useful for
    /// callers that skip picking against a key with too-few
    /// samples to trust.
    pub fn sample_count(&self, key: &PlannerKey) -> usize {
        self.samples.get(key).map(Vec::len).unwrap_or(0)
    }

    /// Pick the best candidate: lowest median latency among
    /// keys that (a) are not blocklisted AND (b) have at least
    /// one recorded sample. Callers who have unbenchmarked
    /// candidates should feed them separately (a strict
    /// planner would run a probe pass first).
    ///
    /// Returns `None` when every candidate is blocklisted or
    /// unbenchmarked.
    pub fn pick_best<'a>(&self, candidates: &'a [PlannerKey]) -> Option<&'a PlannerKey> {
        candidates
            .iter()
            .filter(|k| !self.is_blocklisted(k))
            .filter_map(|k| self.median_latency(k).map(|m| (k, m)))
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .map(|(k, _)| k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(engine: &str, device: &str, digest: &str) -> PlannerKey {
        PlannerKey {
            engine_id: engine.into(),
            device: device.into(),
            model_digest: digest.into(),
        }
    }

    #[test]
    fn empty_db_returns_none_for_median() {
        let db = PerfDatabase::new();
        assert!(db.median_latency(&key("ort", "CPU", "sha256:abc")).is_none());
    }

    #[test]
    fn median_of_single_sample_is_that_sample() {
        let mut db = PerfDatabase::new();
        db.record(key("ov", "CPU", "sha256:1"), 3.4);
        assert_eq!(db.median_latency(&key("ov", "CPU", "sha256:1")), Some(3.4));
    }

    #[test]
    fn median_of_three_samples_picks_middle() {
        let mut db = PerfDatabase::new();
        let k = key("ov", "CPU", "sha256:1");
        db.record(k.clone(), 5.0);
        db.record(k.clone(), 1.0);
        db.record(k.clone(), 3.0);
        assert_eq!(db.median_latency(&k), Some(3.0));
    }

    #[test]
    fn median_of_even_samples_averages_middle_pair() {
        let mut db = PerfDatabase::new();
        let k = key("ov", "CPU", "sha256:1");
        db.record(k.clone(), 1.0);
        db.record(k.clone(), 2.0);
        db.record(k.clone(), 3.0);
        db.record(k.clone(), 4.0);
        assert_eq!(db.median_latency(&k), Some(2.5));
    }

    #[test]
    fn pick_best_returns_lowest_median() {
        let mut db = PerfDatabase::new();
        let ort = key("ort", "CPU", "sha256:1");
        let ov = key("ov", "CPU", "sha256:1");
        db.record(ort.clone(), 7.0);
        db.record(ov.clone(), 3.4);
        let candidates = vec![ort.clone(), ov.clone()];
        assert_eq!(db.pick_best(&candidates), Some(&ov));
    }

    #[test]
    fn pick_best_skips_blocklisted() {
        let mut db = PerfDatabase::new();
        let ort = key("ort", "CPU", "sha256:1");
        let ov = key("ov", "CPU", "sha256:1");
        db.record(ort.clone(), 7.0);
        db.record(ov.clone(), 3.4);
        db.record_failure(ov.clone(), "CPU plugin died on GENERAL_ERROR");
        let candidates = vec![ort.clone(), ov.clone()];
        assert_eq!(db.pick_best(&candidates), Some(&ort));
    }

    #[test]
    fn pick_best_none_when_all_blocklisted() {
        let mut db = PerfDatabase::new();
        let ort = key("ort", "CPU", "sha256:1");
        let ov = key("ov", "CPU", "sha256:1");
        db.record(ort.clone(), 7.0);
        db.record(ov.clone(), 3.4);
        db.record_failure(ort.clone(), "fail");
        db.record_failure(ov.clone(), "fail");
        let candidates = vec![ort, ov];
        assert!(db.pick_best(&candidates).is_none());
    }

    #[test]
    fn pick_best_none_when_no_samples() {
        let db = PerfDatabase::new();
        let ort = key("ort", "CPU", "sha256:1");
        let candidates = vec![ort];
        assert!(db.pick_best(&candidates).is_none());
    }

    #[test]
    fn clear_failure_re_enables_key() {
        let mut db = PerfDatabase::new();
        let k = key("ov", "CPU", "sha256:1");
        db.record(k.clone(), 3.4);
        db.record_failure(k.clone(), "transient");
        assert!(db.is_blocklisted(&k));
        db.clear_failure(&k);
        assert!(!db.is_blocklisted(&k));
        assert_eq!(db.pick_best(&[k.clone()]), Some(&k));
    }

    #[test]
    fn failure_reason_surfaces_recorded_string() {
        let mut db = PerfDatabase::new();
        let k = key("ov", "CPU", "sha256:1");
        db.record_failure(k.clone(), "OpenVINO CPU plugin OOM");
        assert_eq!(db.failure_reason(&k), Some("OpenVINO CPU plugin OOM"));
    }

    #[test]
    fn sample_count_matches_recorded() {
        let mut db = PerfDatabase::new();
        let k = key("ov", "CPU", "sha256:1");
        assert_eq!(db.sample_count(&k), 0);
        db.record(k.clone(), 1.0);
        db.record(k.clone(), 2.0);
        assert_eq!(db.sample_count(&k), 2);
    }
}
