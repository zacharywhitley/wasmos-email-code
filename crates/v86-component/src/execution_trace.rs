//! T1.6 — Execution trace formalization + replay proof.
//!
//! The trace is the canonical, authoritative record of a composed
//! execution. It is both the execution log and the proof artifact.
//!
//! Properties:
//!   - Canonical structure (no implicit state)
//!   - Deterministic replay (re-run → same digests)
//!   - Causal linkage (each step's input = previous step's output)
//!   - Adapter identity preserved per step
//!   - Chain digest computed from step digests
//!
//! This module does not implement caching, distribution, or policies.
//! It formalizes what ChainRecord already proved, and adds replay
//! validation as a first-class operation.

use std::collections::BTreeMap;
use crate::capability_semantics::*;

// ================================================================
// Trace step
// ================================================================

/// A single step in an execution trace.
///
/// This is the canonical unit of execution evidence.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TraceStep {
    /// Step index (0-based, sequential).
    pub index: usize,
    /// Operation that was executed.
    pub operation: String,
    /// Capability kind used.
    pub capability: String,
    /// Adapter that executed this step.
    pub adapter: String,
    /// Digest of the input to this step.
    pub input_digest: String,
    /// Digest of the output from this step.
    pub output_digest: String,
    /// Result status.
    pub status: ResultStatus,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Error (if status != Success).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CanonicalError>,
    /// Whether this step was replayed (matched a prior trace).
    #[serde(default)]
    pub replayed: bool,
}

impl TraceStep {
    /// Compute the step's identity key.
    /// Two steps with the same key should produce the same output
    /// (assuming deterministic adapters).
    pub fn identity_key(&self) -> String {
        digest(&format!("{}:{}:{}:{}", self.input_digest, self.adapter, self.capability, self.operation))
    }
}

// ================================================================
// Execution trace
// ================================================================

/// Canonical execution trace — the authoritative proof artifact
/// for a composed execution.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExecutionTrace {
    /// Trace schema version.
    pub schema_version: String,
    /// Trace identifier.
    pub trace_id: String,
    /// All steps in execution order.
    pub steps: Vec<TraceStep>,
    /// Whether all steps completed successfully.
    pub completed: bool,
    /// Index of the step that failed (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<usize>,
    /// Chain digest: H(step_0.output_digest : step_1.output_digest : ...).
    pub chain_digest: String,
    /// Total duration across all steps.
    pub total_duration_ms: u64,
    /// Number of steps that were replayed (not re-executed).
    #[serde(default)]
    pub replayed_count: usize,
}

impl ExecutionTrace {
    /// Build a trace from a sequence of (CanonicalResult, input_data) pairs.
    pub fn build(trace_id: &str, steps: Vec<(CanonicalResult, String)>) -> Self {
        let mut trace_steps = Vec::new();
        let mut total_ms = 0u64;
        let mut completed = true;
        let mut failed_at = None;

        for (i, (result, input_data)) in steps.iter().enumerate() {
            let succeeded = result.status == ResultStatus::Success;
            let output_data = result.data.clone().unwrap_or_default();

            trace_steps.push(TraceStep {
                index: i,
                operation: result.metadata.operation.clone(),
                capability: result.metadata.capability.clone(),
                adapter: result.metadata.adapter.clone(),
                input_digest: digest(&input_data),
                output_digest: digest(&output_data),
                status: result.status,
                duration_ms: result.metadata.duration_ms,
                error: result.error.clone(),
                replayed: false,
            });

            total_ms += result.metadata.duration_ms;

            if !succeeded && failed_at.is_none() {
                completed = false;
                failed_at = Some(i);
            }
        }

        let chain_digest = compute_chain_digest(&trace_steps);

        Self {
            schema_version: "1.0".into(),
            trace_id: trace_id.into(),
            steps: trace_steps,
            completed,
            failed_at,
            chain_digest,
            total_duration_ms: total_ms,
            replayed_count: 0,
        }
    }

    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("parse trace: {}", e))
    }
}

fn compute_chain_digest(steps: &[TraceStep]) -> String {
    let combined: String = steps.iter()
        .map(|s| s.output_digest.clone())
        .collect::<Vec<_>>()
        .join(":");
    digest(&combined)
}

// ================================================================
// Replay validation
// ================================================================

/// Result of replaying a trace against a new execution.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReplayValidation {
    /// Whether the replay matched the original trace.
    pub valid: bool,
    /// Steps that matched.
    pub matched_steps: usize,
    /// Steps that diverged.
    pub diverged_steps: usize,
    /// First divergence (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_divergence: Option<ReplayDivergence>,
    /// Whether chain digests match.
    pub chain_digest_match: bool,
}

/// Description of where a replay diverged from the original.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReplayDivergence {
    pub step_index: usize,
    pub field: String,
    pub expected: String,
    pub actual: String,
}

/// Validate a new trace against an expected (original) trace.
///
/// This is pure validation — it does not execute anything.
/// It checks that a re-execution produced the same results.
pub fn validate_replay(expected: &ExecutionTrace, actual: &ExecutionTrace) -> ReplayValidation {
    let mut matched = 0;
    let mut diverged = 0;
    let mut first_divergence = None;

    let max_steps = expected.steps.len().max(actual.steps.len());

    for i in 0..max_steps {
        match (expected.steps.get(i), actual.steps.get(i)) {
            (Some(exp), Some(act)) => {
                // Check critical fields
                if exp.output_digest != act.output_digest {
                    diverged += 1;
                    if first_divergence.is_none() {
                        first_divergence = Some(ReplayDivergence {
                            step_index: i,
                            field: "output_digest".into(),
                            expected: exp.output_digest.clone(),
                            actual: act.output_digest.clone(),
                        });
                    }
                } else if exp.input_digest != act.input_digest {
                    diverged += 1;
                    if first_divergence.is_none() {
                        first_divergence = Some(ReplayDivergence {
                            step_index: i,
                            field: "input_digest".into(),
                            expected: exp.input_digest.clone(),
                            actual: act.input_digest.clone(),
                        });
                    }
                } else if exp.adapter != act.adapter {
                    diverged += 1;
                    if first_divergence.is_none() {
                        first_divergence = Some(ReplayDivergence {
                            step_index: i,
                            field: "adapter".into(),
                            expected: exp.adapter.clone(),
                            actual: act.adapter.clone(),
                        });
                    }
                } else if exp.status != act.status {
                    diverged += 1;
                    if first_divergence.is_none() {
                        first_divergence = Some(ReplayDivergence {
                            step_index: i,
                            field: "status".into(),
                            expected: format!("{:?}", exp.status),
                            actual: format!("{:?}", act.status),
                        });
                    }
                } else {
                    matched += 1;
                }
            }
            (Some(_), None) => {
                diverged += 1;
                if first_divergence.is_none() {
                    first_divergence = Some(ReplayDivergence {
                        step_index: i,
                        field: "step_count".into(),
                        expected: "step exists".into(),
                        actual: "missing".into(),
                    });
                }
            }
            (None, Some(_)) => {
                diverged += 1;
                if first_divergence.is_none() {
                    first_divergence = Some(ReplayDivergence {
                        step_index: i,
                        field: "step_count".into(),
                        expected: "no step".into(),
                        actual: "extra step".into(),
                    });
                }
            }
            (None, None) => break,
        }
    }

    ReplayValidation {
        valid: diverged == 0 && expected.chain_digest == actual.chain_digest,
        matched_steps: matched,
        diverged_steps: diverged,
        first_divergence,
        chain_digest_match: expected.chain_digest == actual.chain_digest,
    }
}

/// Minimal replay shortcut: check if a step can be skipped based
/// on a prior trace. Only valid if input_digest and adapter match
/// AND the output_digest from the prior trace is verified.
///
/// This is NOT caching. It is a deterministic replay optimization.
pub fn can_replay_step(
    prior_step: &TraceStep,
    current_input_digest: &str,
    current_adapter: &str,
) -> bool {
    prior_step.status == ResultStatus::Success
        && prior_step.input_digest == current_input_digest
        && prior_step.adapter == current_adapter
        && !prior_step.replayed // don't chain replays without verification
}

// ================================================================
// Digest
// ================================================================

fn digest(content: &str) -> String {
    let mut h: u32 = 0x811c9dc5;
    for b in content.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("{:08x}", h)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn success(op: &str, cap: &str, adapter: &str, data: &str, ms: u64) -> CanonicalResult {
        CanonicalResult {
            status: ResultStatus::Success,
            data: Some(data.into()),
            error: None,
            metadata: ResultMetadata {
                adapter: adapter.into(),
                capability: cap.into(),
                operation: op.into(),
                duration_ms: ms,
                extra: BTreeMap::new(),
            },
        }
    }

    fn failure(op: &str, cap: &str) -> CanonicalResult {
        CanonicalResult {
            status: ResultStatus::Error,
            data: None,
            error: Some(CanonicalError::NotFoundPath { path: "/missing".into() }),
            metadata: ResultMetadata {
                adapter: "wasi-filesystem".into(),
                capability: cap.into(),
                operation: op.into(),
                duration_ms: 1,
                extra: BTreeMap::new(),
            },
        }
    }

    fn sample_trace() -> ExecutionTrace {
        ExecutionTrace::build("test-trace", vec![
            (success("fetch_json", "network.fetch", "wasi-http", r#"{"key":"val"}"#, 150), "".into()),
            (success("write_json", "filesystem.write", "wasi-filesystem", "wrote 13 bytes", 5), r#"{"key":"val"}"#.into()),
            (success("hash_file", "filesystem.read", "wasi-filesystem", "a1b2c3d4", 2), "wrote 13 bytes".into()),
        ])
    }

    // ---- Trace construction ----

    #[test]
    fn trace_builds_from_results() {
        let trace = sample_trace();
        assert_eq!(trace.step_count(), 3);
        assert!(trace.completed);
        assert!(trace.failed_at.is_none());
        assert!(!trace.chain_digest.is_empty());
    }

    #[test]
    fn trace_preserves_adapter_identity() {
        let trace = sample_trace();
        assert_eq!(trace.steps[0].adapter, "wasi-http");
        assert_eq!(trace.steps[1].adapter, "wasi-filesystem");
        assert_eq!(trace.steps[2].adapter, "wasi-filesystem");
    }

    #[test]
    fn trace_preserves_causal_linkage() {
        let trace = sample_trace();
        // Step 1's input should be step 0's output content digested
        // (the input_data we passed matches the output from step 0)
        assert_eq!(trace.steps[1].input_digest, digest(r#"{"key":"val"}"#));
        assert_eq!(trace.steps[0].output_digest, digest(r#"{"key":"val"}"#));
        // These should match because the output of step 0 IS the input to step 1
        assert_eq!(trace.steps[0].output_digest, trace.steps[1].input_digest);
    }

    #[test]
    fn trace_records_failure() {
        let trace = ExecutionTrace::build("fail-trace", vec![
            (success("op1", "cap", "a", "ok", 10), "".into()),
            (failure("op2", "cap"), "ok".into()),
        ]);
        assert!(!trace.completed);
        assert_eq!(trace.failed_at, Some(1));
        assert_eq!(trace.steps[1].status, ResultStatus::Error);
    }

    // ---- Deterministic replay ----

    #[test]
    fn identical_traces_validate() {
        let t1 = sample_trace();
        let t2 = sample_trace();
        let validation = validate_replay(&t1, &t2);
        assert!(validation.valid);
        assert!(validation.chain_digest_match);
        assert_eq!(validation.matched_steps, 3);
        assert_eq!(validation.diverged_steps, 0);
    }

    #[test]
    fn divergent_output_detected() {
        let t1 = sample_trace();
        let mut t2 = sample_trace();
        // Mutate step 2's output
        t2.steps[2].output_digest = "deadbeef".into();
        t2.chain_digest = "tampered".into();

        let validation = validate_replay(&t1, &t2);
        assert!(!validation.valid);
        assert_eq!(validation.diverged_steps, 1);
        assert_eq!(validation.first_divergence.as_ref().unwrap().step_index, 2);
        assert_eq!(validation.first_divergence.as_ref().unwrap().field, "output_digest");
    }

    #[test]
    fn divergent_adapter_detected() {
        let t1 = sample_trace();
        let mut t2 = sample_trace();
        t2.steps[0].adapter = "curl-component".into();

        let validation = validate_replay(&t1, &t2);
        assert!(!validation.valid);
        assert_eq!(validation.first_divergence.as_ref().unwrap().field, "adapter");
    }

    #[test]
    fn divergent_status_detected() {
        let t1 = sample_trace();
        let mut t2 = sample_trace();
        t2.steps[1].status = ResultStatus::Error;

        let validation = validate_replay(&t1, &t2);
        assert!(!validation.valid);
        assert_eq!(validation.first_divergence.as_ref().unwrap().field, "status");
    }

    #[test]
    fn missing_step_detected() {
        let t1 = sample_trace();
        let mut t2 = sample_trace();
        t2.steps.pop(); // remove last step

        let validation = validate_replay(&t1, &t2);
        assert!(!validation.valid);
        assert_eq!(validation.first_divergence.as_ref().unwrap().field, "step_count");
    }

    #[test]
    fn extra_step_detected() {
        let t1 = sample_trace();
        let mut t2 = sample_trace();
        t2.steps.push(TraceStep {
            index: 3,
            operation: "extra".into(),
            capability: "cap".into(),
            adapter: "a".into(),
            input_digest: "x".into(),
            output_digest: "y".into(),
            status: ResultStatus::Success,
            duration_ms: 1,
            error: None,
            replayed: false,
        });

        let validation = validate_replay(&t1, &t2);
        assert!(!validation.valid);
    }

    // ---- Chain digest determinism ----

    #[test]
    fn chain_digest_deterministic() {
        let t1 = sample_trace();
        let t2 = sample_trace();
        assert_eq!(t1.chain_digest, t2.chain_digest);
    }

    #[test]
    fn different_data_different_chain_digest() {
        let t1 = sample_trace();
        let t2 = ExecutionTrace::build("diff", vec![
            (success("fetch_json", "network.fetch", "wasi-http", "different data", 150), "".into()),
        ]);
        assert_ne!(t1.chain_digest, t2.chain_digest);
    }

    // ---- Replay shortcut ----

    #[test]
    fn replay_shortcut_matches() {
        let trace = sample_trace();
        let step = &trace.steps[0];
        assert!(can_replay_step(step, &step.input_digest, &step.adapter));
    }

    #[test]
    fn replay_shortcut_rejects_different_input() {
        let trace = sample_trace();
        let step = &trace.steps[0];
        assert!(!can_replay_step(step, "different_input", &step.adapter));
    }

    #[test]
    fn replay_shortcut_rejects_different_adapter() {
        let trace = sample_trace();
        let step = &trace.steps[0];
        assert!(!can_replay_step(step, &step.input_digest, "wrong-adapter"));
    }

    #[test]
    fn replay_shortcut_rejects_failed_step() {
        let trace = ExecutionTrace::build("fail", vec![
            (failure("op", "cap"), "".into()),
        ]);
        let step = &trace.steps[0];
        assert!(!can_replay_step(step, &step.input_digest, &step.adapter));
    }

    // ---- JSON roundtrip ----

    #[test]
    fn trace_json_roundtrip() {
        let trace = sample_trace();
        let json = trace.to_json();
        let parsed = ExecutionTrace::from_json(&json).unwrap();
        assert_eq!(parsed.chain_digest, trace.chain_digest);
        assert_eq!(parsed.step_count(), trace.step_count());
        assert_eq!(parsed.steps[0].adapter, "wasi-http");
    }

    // ---- Step identity ----

    #[test]
    fn step_identity_key_deterministic() {
        let trace = sample_trace();
        let k1 = trace.steps[0].identity_key();
        let k2 = trace.steps[0].identity_key();
        assert_eq!(k1, k2);
    }

    #[test]
    fn different_inputs_different_identity() {
        let trace = sample_trace();
        let k0 = trace.steps[0].identity_key();
        let k1 = trace.steps[1].identity_key();
        assert_ne!(k0, k1);
    }
}
