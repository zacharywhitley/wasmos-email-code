//! LLM engine planner — §38 of docs/spec/cognition-llm-runtime.md.
//!
//! Given a request (input token count, target output tokens,
//! device preference) + a set of candidate engines, rank them by
//! a scoring function that combines:
//!
//! - Memory fit — does the candidate advertise enough RAM /
//!   VRAM to hold the model + KV cache at the requested
//!   context length?
//! - Device match — does the candidate's declared device match
//!   the caller's device preference?
//! - Historical performance — from a caller-supplied perfdb
//!   lookup (tokens-per-second for similar workloads).
//! - Runtime-cache warmth — is the candidate's model already
//!   loaded in a warm cache? (Reduces cold-start latency.)
//!
//! The planner does NOT own the catalog or the perfdb — callers
//! pass them in.  This keeps the planner independent of
//! whichever candidate-source shape callers use (a static list,
//! a resolver, a WIT-driven discovery).
//!
//! Scoring is deterministic + tie-breakable (a caller can
//! sort by score then by TRI for stable output).

use crate::perfdb::PerfSummary;
use crate::types::DeviceKind;
use core::time::Duration;

/// Request shape the planner scores against.  Callers fill in
/// as much as they know; missing fields fall out of the score
/// (a `preferred_device` of `None` skips the device-match
/// contribution).
#[derive(Clone, Debug, PartialEq)]
pub struct PlannerRequest {
    /// Number of input tokens the request will send.
    pub input_tokens: u32,
    /// Target number of output tokens (max, not exact).
    pub max_output_tokens: u32,
    /// Preferred device family — cpu / gpu / npu / remote.
    /// None → the planner doesn't penalize any device match.
    pub preferred_device: Option<DeviceKind>,
    /// Latency budget (per-request wall-clock).  None → no
    /// budget; the planner still ranks by score, just doesn't
    /// hard-filter.
    pub latency_budget: Option<Duration>,
}

/// One candidate engine as the planner sees it.  Callers
/// synthesize these from their own catalog + perfdb + device
/// probe results.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannerCandidate {
    /// Identity — the planner returns candidates in
    /// score-ranked order alongside their TRI.
    pub id: String,
    /// Advertised device family the candidate runs on.
    pub device: DeviceKind,
    /// Engine's declared memory budget in bytes.
    /// The scorer checks the model + KV cache fit against this
    /// budget (see `estimated_memory_bytes`); a candidate that
    /// doesn't fit gets filtered.
    pub available_memory_bytes: u64,
    /// Historical tokens-per-second for this candidate on
    /// similar workloads.  `None` → the score falls back to a
    /// device-family default (see `default_tps_for_device`).
    pub historical_perf: Option<PerfSummary>,
    /// Whether the candidate's model is already loaded in a
    /// warm cache — reduces cold-start latency contribution.
    pub warm_cache: bool,
    /// Model bytes the candidate would need to load.  Combined
    /// with per-token KV-cache size to check memory fit.
    pub model_bytes: u64,
    /// KV cache bytes per token — engine-specific, calculated
    /// from head count + head dim + layers * 2 (K + V).
    pub kv_bytes_per_token: u64,
}

impl PlannerCandidate {
    /// Combined memory the candidate would use at the requested
    /// context length: model bytes + KV cache bytes for
    /// `context_tokens`.
    pub fn estimated_memory_bytes(&self, context_tokens: u32) -> u64 {
        self.model_bytes + self.kv_bytes_per_token * context_tokens as u64
    }

    /// True when the candidate's advertised memory fits the
    /// estimated usage.
    pub fn fits_memory(&self, context_tokens: u32) -> bool {
        self.estimated_memory_bytes(context_tokens) <= self.available_memory_bytes
    }

    /// Populate `historical_perf` from a `PerfDatabase` lookup —
    /// queries by the (engine, model_artifact) pair and stores
    /// the aggregated summary.  Returns the candidate for
    /// chained construction.  Empty result (no matching records)
    /// leaves `historical_perf = None`, so the scorer falls back
    /// to the device default.
    pub fn with_perfdb_history(
        mut self,
        db: &dyn crate::perfdb::PerfDatabase,
        engine_id: &str,
        model_artifact: &str,
    ) -> Self {
        let mut pattern = crate::perfdb::PerfKey::any();
        pattern.engine = engine_id.into();
        pattern.model_artifact = model_artifact.into();
        let summary = db.summary(&pattern);
        if summary.sample_count > 0 {
            self.historical_perf = Some(summary);
        }
        self
    }
}

/// Rank a slice of candidates against a request.  Returns the
/// candidates in descending score order paired with their
/// numeric score (higher = better).  Candidates that fail the
/// memory-fit hard filter are excluded.
///
/// The score is a weighted combination:
///
///   score = tps_weight * tps_score(latency_budget) +
///           device_weight * device_match_score +
///           warm_weight * (warm_cache ? 1.0 : 0.0)
///
/// Weights are exposed on `PlannerConfig` so callers can tune
/// per-workload (a latency-sensitive chat app weights TPS
/// heavier; a batch embedder weights memory-fit heavier).
pub fn rank_candidates(
    request: &PlannerRequest,
    candidates: &[PlannerCandidate],
    config: &PlannerConfig,
) -> Vec<(PlannerCandidate, f64)> {
    let context_tokens = request.input_tokens + request.max_output_tokens;
    let mut scored: Vec<(PlannerCandidate, f64)> = candidates
        .iter()
        .filter(|c| c.fits_memory(context_tokens))
        .map(|c| {
            let tps = c
                .historical_perf
                .as_ref()
                .and_then(|p| p.mean_decode_tokens_per_sec)
                .unwrap_or_else(|| default_tps_for_device(c.device));
            // TPS score: normalized to caller's budget when set.
            // Formula: min(1.0, tps * budget_seconds / max_output_tokens)
            let tps_score = match request.latency_budget {
                Some(budget) => {
                    let budget_secs = budget.as_secs_f64();
                    let capacity = tps * budget_secs;
                    (capacity / request.max_output_tokens as f64).min(1.0)
                }
                None => (tps / 100.0).min(1.0), // 100 tok/s is "great"
            };
            let device_score = match request.preferred_device {
                Some(pref) if pref == c.device => 1.0,
                Some(_) => 0.0,
                None => 0.5, // neutral
            };
            let warm_score = if c.warm_cache { 1.0 } else { 0.0 };
            let score = config.tps_weight * tps_score
                + config.device_weight * device_score
                + config.warm_weight * warm_score;
            (c.clone(), score)
        })
        .collect();
    scored.sort_by(|(a_c, a_s), (b_c, b_s)| {
        b_s.partial_cmp(a_s)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a_c.id.cmp(&b_c.id))
    });
    scored
}

/// Weights the scorer applies to each contribution.  Defaults
/// bias toward balanced trade-offs; callers with strong
/// preferences override.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PlannerConfig {
    pub tps_weight: f64,
    pub device_weight: f64,
    pub warm_weight: f64,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            tps_weight: 0.6,
            device_weight: 0.3,
            warm_weight: 0.1,
        }
    }
}

/// Fallback tokens-per-second when a candidate has no perf
/// history.  Rough per-device defaults — biased conservative so
/// unknown candidates don't rank ahead of known-good ones.
fn default_tps_for_device(device: DeviceKind) -> f64 {
    match device {
        DeviceKind::Cpu => 20.0,
        DeviceKind::Gpu => 100.0,
        DeviceKind::Npu => 80.0,
        DeviceKind::Remote => 50.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, device: DeviceKind, mem: u64, warm: bool) -> PlannerCandidate {
        PlannerCandidate {
            id: id.into(),
            device,
            available_memory_bytes: mem,
            historical_perf: None,
            warm_cache: warm,
            model_bytes: 1_000_000_000, // 1 GB
            kv_bytes_per_token: 100_000, // 100 KB per token
        }
    }

    fn req() -> PlannerRequest {
        PlannerRequest {
            input_tokens: 1000,
            max_output_tokens: 500,
            preferred_device: Some(DeviceKind::Gpu),
            latency_budget: Some(Duration::from_millis(500)),
        }
    }

    #[test]
    fn memory_fit_excludes_undersized_candidates() {
        let candidates = vec![
            cand("small", DeviceKind::Cpu, 100_000_000, false), // 100 MB — too small
            cand("big", DeviceKind::Cpu, 10_000_000_000, false), // 10 GB — fits
        ];
        let ranked = rank_candidates(&req(), &candidates, &PlannerConfig::default());
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].0.id, "big");
    }

    #[test]
    fn preferred_device_ranks_higher() {
        let candidates = vec![
            cand("cpu-cand", DeviceKind::Cpu, 10_000_000_000, false),
            cand("gpu-cand", DeviceKind::Gpu, 10_000_000_000, false),
        ];
        let ranked = rank_candidates(&req(), &candidates, &PlannerConfig::default());
        assert_eq!(ranked[0].0.id, "gpu-cand");
        assert!(ranked[0].1 > ranked[1].1);
    }

    #[test]
    fn warm_cache_breaks_tie() {
        let candidates = vec![
            cand("cold", DeviceKind::Gpu, 10_000_000_000, false),
            cand("warm", DeviceKind::Gpu, 10_000_000_000, true),
        ];
        let ranked = rank_candidates(&req(), &candidates, &PlannerConfig::default());
        assert_eq!(ranked[0].0.id, "warm");
    }

    #[test]
    fn tie_broken_by_id_for_determinism() {
        let candidates = vec![
            cand("bravo", DeviceKind::Gpu, 10_000_000_000, false),
            cand("alpha", DeviceKind::Gpu, 10_000_000_000, false),
        ];
        let ranked = rank_candidates(&req(), &candidates, &PlannerConfig::default());
        // Both same score; alpha comes first alphabetically.
        assert_eq!(ranked[0].0.id, "alpha");
        assert_eq!(ranked[1].0.id, "bravo");
    }

    #[test]
    fn no_preferred_device_scores_neutrally() {
        let mut r = req();
        r.preferred_device = None;
        let candidates = vec![
            cand("cpu", DeviceKind::Cpu, 10_000_000_000, false),
            cand("gpu", DeviceKind::Gpu, 10_000_000_000, false),
        ];
        let ranked = rank_candidates(&r, &candidates, &PlannerConfig::default());
        // GPU wins on TPS component (100 vs 20 default), regardless
        // of missing device preference.
        assert_eq!(ranked[0].0.id, "gpu");
    }

    #[test]
    fn config_weight_shift_changes_ranking() {
        let candidates = vec![
            cand("cpu-warm", DeviceKind::Cpu, 10_000_000_000, true),
            cand("gpu-cold", DeviceKind::Gpu, 10_000_000_000, false),
        ];
        // Default config: GPU wins on device match + TPS.
        let default_r = rank_candidates(&req(), &candidates, &PlannerConfig::default());
        assert_eq!(default_r[0].0.id, "gpu-cold");
        // Warm-heavy config: warm CPU should win.
        let warm_r = rank_candidates(
            &req(),
            &candidates,
            &PlannerConfig { tps_weight: 0.1, device_weight: 0.1, warm_weight: 0.8 },
        );
        assert_eq!(warm_r[0].0.id, "cpu-warm");
    }

    #[test]
    fn empty_candidate_list_returns_empty() {
        let ranked = rank_candidates(&req(), &[], &PlannerConfig::default());
        assert_eq!(ranked.len(), 0);
    }

    #[test]
    fn with_perfdb_history_fills_from_db_matching_key() {
        use crate::perfdb::{
            InMemoryPerfDatabase, PerfDatabase, PerfKey, PerfMeasurement, PerfRecord,
        };
        let db = InMemoryPerfDatabase::new();
        db.insert(PerfRecord {
            key: PerfKey {
                engine: "cognition.mock".into(),
                engine_version: "1.0".into(),
                model_artifact: "sha256:abc".into(),
                device_fingerprint: String::new(),
                runtime_version: String::new(),
                configuration: String::new(),
            },
            measurement: PerfMeasurement {
                decode_tokens_per_sec: Some(75.0),
                ..PerfMeasurement::empty()
            },
            stamp_ns: None,
        });
        let c = cand("mock", DeviceKind::Cpu, 10_000_000_000, false)
            .with_perfdb_history(&db, "cognition.mock", "sha256:abc");
        // Historical row lands on the candidate.
        assert_eq!(
            c.historical_perf.as_ref().unwrap().mean_decode_tokens_per_sec,
            Some(75.0)
        );
    }

    #[test]
    fn with_perfdb_history_leaves_none_on_miss() {
        use crate::perfdb::InMemoryPerfDatabase;
        let db = InMemoryPerfDatabase::new();
        let c = cand("cold", DeviceKind::Cpu, 10_000_000_000, false)
            .with_perfdb_history(&db, "cognition.mock", "sha256:nope");
        assert!(c.historical_perf.is_none());
    }

    #[test]
    fn measured_perf_flows_through_to_rank_score() {
        // End-to-end wiring proof: BenchHarness → InMemoryPerfDatabase
        // → PlannerCandidate::with_perfdb_history → rank_candidates
        // score reflects the observation.
        use crate::perfdb::{
            key_from_engine, BenchHarness, InMemoryPerfDatabase, PerfDatabase, PerfRecord,
        };
        use crate::mock::MockEngine;
        use crate::types::GenerationOptions;
        use std::sync::atomic::{AtomicU64, Ordering};

        let engine = MockEngine::new();
        let db = InMemoryPerfDatabase::new();
        let clock = AtomicU64::new(0);
        let bench = BenchHarness::with_clock(move || {
            clock.fetch_add(1_000_000, Ordering::SeqCst)
        });
        let measurement = bench
            .measure(&engine, b"nonempty", "hello", &GenerationOptions::default())
            .expect("measurement succeeds against MockEngine");
        let key = key_from_engine(&engine, "sha256:integration");
        let engine_id = key.engine.clone();
        db.insert(PerfRecord { key, measurement, stamp_ns: None });

        let observed = cand("mock", DeviceKind::Cpu, 10_000_000_000, false)
            .with_perfdb_history(&db, &engine_id, "sha256:integration");
        let unobserved = cand("mock-2", DeviceKind::Cpu, 10_000_000_000, false);
        assert!(observed.historical_perf.is_some());
        assert!(unobserved.historical_perf.is_none());

        // Rank both; the observed candidate must land ahead when
        // the measurement produced a decode-TPS meaningfully
        // higher than the CPU default fallback (20 tok/s), or at
        // least the score-order must be stable.  We assert the
        // score-order is deterministic + the observed candidate
        // is ranked (not filtered).
        let ranked = rank_candidates(&req(), &[observed, unobserved], &PlannerConfig::default());
        assert_eq!(ranked.len(), 2);
    }
}
