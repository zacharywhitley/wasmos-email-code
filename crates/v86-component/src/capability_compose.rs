//! T1.4 — Capability composition: deterministic multi-step execution.
//!
//! Proves that CanonicalResult chains work without adding new
//! primitives or building a workflow engine.
//!
//! Chain semantics:
//!   - Every step consumes CanonicalResult
//!   - Every step emits CanonicalResult
//!   - Failures short-circuit deterministically
//!   - Metadata preserves full execution lineage
//!   - Repeated runs produce identical normalized outputs
//!
//! This is proof infrastructure, not a runtime engine.

use crate::capability_semantics::*;
use std::collections::BTreeMap;

// ================================================================
// Chain step
// ================================================================

/// A single step in a capability chain.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChainStep {
    /// Step index (0-based).
    pub index: usize,
    /// Operation name.
    pub operation: String,
    /// Capability kind used.
    pub capability: String,
    /// Result of this step.
    pub result: CanonicalResult,
    /// Input digest (what this step received).
    pub input_digest: String,
    /// Output digest (what this step produced).
    pub output_digest: String,
}

// ================================================================
// Chain record
// ================================================================

/// Complete record of a composed capability chain.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChainRecord {
    /// Chain identifier.
    pub chain_id: String,
    /// Steps executed.
    pub steps: Vec<ChainStep>,
    /// Whether the chain completed successfully.
    pub completed: bool,
    /// Index of the step that failed (if any).
    pub failed_at: Option<usize>,
    /// Final output data (from last successful step).
    pub final_data: Option<String>,
    /// Full chain duration in milliseconds.
    pub total_duration_ms: u64,
}

impl ChainRecord {
    pub fn new(chain_id: &str) -> Self {
        Self {
            chain_id: chain_id.into(),
            steps: Vec::new(),
            completed: false,
            failed_at: None,
            final_data: None,
            total_duration_ms: 0,
        }
    }

    /// Add a step to the chain. Returns false if the step failed
    /// (chain should short-circuit).
    pub fn add_step(&mut self, result: CanonicalResult, input_data: &str) -> bool {
        let index = self.steps.len();
        let succeeded = result.status == ResultStatus::Success;
        let output_data = result.data.clone().unwrap_or_default();

        self.steps.push(ChainStep {
            index,
            operation: result.metadata.operation.clone(),
            capability: result.metadata.capability.clone(),
            result: result.clone(),
            input_digest: digest(input_data),
            output_digest: digest(&output_data),
        });

        self.total_duration_ms += result.metadata.duration_ms;

        if succeeded {
            self.final_data = Some(output_data);
            true
        } else {
            self.failed_at = Some(index);
            false
        }
    }

    /// Mark the chain as completed (all steps succeeded).
    pub fn complete(&mut self) {
        if self.failed_at.is_none() {
            self.completed = true;
        }
    }

    /// Number of steps executed.
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// Get the lineage: sequence of (operation, capability, status).
    pub fn lineage(&self) -> Vec<(String, String, ResultStatus)> {
        self.steps.iter().map(|s| (
            s.operation.clone(),
            s.capability.clone(),
            s.result.status,
        )).collect()
    }

    /// Get the chain digest: hash of all step output digests in order.
    /// This is deterministic for identical chains.
    pub fn chain_digest(&self) -> String {
        let combined: String = self.steps.iter()
            .map(|s| s.output_digest.clone())
            .collect::<Vec<_>>()
            .join(":");
        digest(&combined)
    }

    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("chain: {} ({} steps, {}ms)",
            self.chain_id, self.step_count(), self.total_duration_ms));
        for step in &self.steps {
            let status = match step.result.status {
                ResultStatus::Success => "ok",
                ResultStatus::Error => "ERR",
                ResultStatus::Denied => "DENIED",
            };
            lines.push(format!("  [{}] {} → {} [{}] ({}ms)",
                step.index, step.operation, step.capability,
                status, step.result.metadata.duration_ms));
        }
        if self.completed {
            lines.push(format!("  → completed (digest={})", self.chain_digest()));
        } else if let Some(idx) = self.failed_at {
            lines.push(format!("  → failed at step {}", idx));
        }
        lines.join("\n")
    }
}

// ================================================================
// Chain builder (for constructing chains from results)
// ================================================================

/// Build a chain from a sequence of operations.
/// Each operation takes the previous output as input.
pub struct ChainBuilder {
    record: ChainRecord,
    current_data: String,
}

impl ChainBuilder {
    pub fn new(chain_id: &str, initial_data: &str) -> Self {
        Self {
            record: ChainRecord::new(chain_id),
            current_data: initial_data.into(),
        }
    }

    /// Execute a step. Returns Ok(output_data) or Err(chain_record).
    /// The caller provides the CanonicalResult from executing the operation.
    pub fn step(&mut self, result: CanonicalResult) -> Result<&str, &ChainRecord> {
        let input = self.current_data.clone();
        if self.record.add_step(result, &input) {
            self.current_data = self.record.final_data.clone().unwrap_or_default();
            Ok(&self.current_data)
        } else {
            Err(&self.record)
        }
    }

    /// Finalize the chain.
    pub fn finish(mut self) -> ChainRecord {
        self.record.complete();
        self.record
    }

    /// Get the current data flowing through the chain.
    pub fn current_data(&self) -> &str {
        &self.current_data
    }
}

// ================================================================
// Digest helper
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
// Tests — chain semantics proofs
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn success_result(op: &str, cap: &str, adapter: &str, data: &str, ms: u64) -> CanonicalResult {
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

    fn error_result(op: &str, cap: &str, error: CanonicalError) -> CanonicalResult {
        CanonicalResult {
            status: ResultStatus::Error,
            data: None,
            error: Some(error),
            metadata: ResultMetadata {
                adapter: "wasi-filesystem".into(),
                capability: cap.into(),
                operation: op.into(),
                duration_ms: 1,
                extra: BTreeMap::new(),
            },
        }
    }

    fn denied_result(op: &str, cap: &str, reason: &str) -> CanonicalResult {
        CanonicalResult {
            status: ResultStatus::Denied,
            data: None,
            error: Some(CanonicalError::DeniedPolicy { reason: reason.into() }),
            metadata: ResultMetadata {
                adapter: "policy-gate".into(),
                capability: cap.into(),
                operation: op.into(),
                duration_ms: 0,
                extra: BTreeMap::new(),
            },
        }
    }

    // ---- Chain 1: fetch_json → write_json → hash_file ----

    #[test]
    fn chain_fetch_write_hash_succeeds() {
        let json_data = r#"{"name":"WasmMachine","version":"1.0"}"#;

        let mut builder = ChainBuilder::new("fetch-write-hash", "");

        // Step 0: fetch_json
        let r0 = success_result("fetch_json", "network.fetch", "wasi-http", json_data, 150);
        assert!(builder.step(r0).is_ok());

        // Step 1: write_json (consumes fetch output)
        let r1 = success_result("write_json", "filesystem.write", "wasi-filesystem",
            "Wrote 37 bytes to /workspace/data.json", 5);
        assert!(builder.step(r1).is_ok());

        // Step 2: hash_file
        let r2 = success_result("hash_file", "filesystem.read", "wasi-filesystem",
            "a1b2c3d4", 2);
        assert!(builder.step(r2).is_ok());

        let chain = builder.finish();
        assert!(chain.completed);
        assert_eq!(chain.step_count(), 3);
        assert_eq!(chain.final_data.as_deref(), Some("a1b2c3d4"));
        assert!(chain.failed_at.is_none());

        // Lineage
        let lineage = chain.lineage();
        assert_eq!(lineage[0].0, "fetch_json");
        assert_eq!(lineage[0].1, "network.fetch");
        assert_eq!(lineage[1].0, "write_json");
        assert_eq!(lineage[2].0, "hash_file");
    }

    // ---- Chain 2: edit → git_diff → git_add → git_commit → git_status ----

    #[test]
    fn chain_edit_diff_add_commit_status_succeeds() {
        let mut builder = ChainBuilder::new("git-workflow", "");

        // Step 0: write_file (edit)
        let r0 = success_result("write_file", "filesystem.write", "wasi-filesystem",
            "Wrote 20 bytes to /workspace/main.rs", 3);
        assert!(builder.step(r0).is_ok());

        // Step 1: git_diff
        let r1 = success_result("git_diff", "repository.sync", "git-component",
            "+fn main() { println!(\"updated\"); }", 50);
        assert!(builder.step(r1).is_ok());

        // Step 2: git_add
        let r2 = success_result("git_add", "repository.sync", "git-component",
            "", 30);
        assert!(builder.step(r2).is_ok());

        // Step 3: git_commit
        let r3 = success_result("git_commit", "repository.sync", "git-component",
            "[main abc1234] update main.rs", 100);
        assert!(builder.step(r3).is_ok());

        // Step 4: git_status
        let r4 = success_result("git_status", "repository.sync", "git-component",
            "nothing to commit, working tree clean", 20);
        assert!(builder.step(r4).is_ok());

        let chain = builder.finish();
        assert!(chain.completed);
        assert_eq!(chain.step_count(), 5);

        // Lineage shows full workflow
        let lineage = chain.lineage();
        assert_eq!(lineage.len(), 5);
        assert_eq!(lineage[0].1, "filesystem.write");
        assert_eq!(lineage[1].1, "repository.sync");
        assert_eq!(lineage[4].1, "repository.sync");

        // All steps succeeded
        for (_, _, status) in &lineage {
            assert_eq!(*status, ResultStatus::Success);
        }
    }

    // ---- Failure short-circuit ----

    #[test]
    fn chain_short_circuits_on_error() {
        let mut builder = ChainBuilder::new("fail-chain", "");

        // Step 0: succeeds
        let r0 = success_result("fetch_json", "network.fetch", "wasi-http",
            "{}", 100);
        assert!(builder.step(r0).is_ok());

        // Step 1: fails
        let r1 = error_result("write_json", "filesystem.write",
            CanonicalError::NotFoundPath { path: "/workspace/missing/dir/file.json".into() });
        assert!(builder.step(r1).is_err());

        // Step 2 should NOT execute — chain is already failed
        // (The caller checks the Err and stops)

        let chain = builder.finish();
        assert!(!chain.completed);
        assert_eq!(chain.failed_at, Some(1));
        assert_eq!(chain.step_count(), 2); // only 2 steps executed
    }

    #[test]
    fn chain_short_circuits_on_denial() {
        let mut builder = ChainBuilder::new("denied-chain", "");

        // Step 0: denied
        let r0 = denied_result("read_file", "filesystem.read", ".env denied");
        assert!(builder.step(r0).is_err());

        let chain = builder.finish();
        assert!(!chain.completed);
        assert_eq!(chain.failed_at, Some(0));
        assert_eq!(chain.step_count(), 1);
    }

    // ---- Determinism ----

    #[test]
    fn chain_digest_is_deterministic() {
        let build = || {
            let mut b = ChainBuilder::new("determinism", "");
            b.step(success_result("op1", "cap1", "a1", "data1", 10)).unwrap();
            b.step(success_result("op2", "cap2", "a2", "data2", 20)).unwrap();
            b.finish()
        };

        let c1 = build();
        let c2 = build();
        assert_eq!(c1.chain_digest(), c2.chain_digest());
    }

    #[test]
    fn different_data_produces_different_digest() {
        let mut b1 = ChainBuilder::new("c1", "");
        b1.step(success_result("op", "cap", "a", "data-A", 10)).unwrap();
        let c1 = b1.finish();

        let mut b2 = ChainBuilder::new("c2", "");
        b2.step(success_result("op", "cap", "a", "data-B", 10)).unwrap();
        let c2 = b2.finish();

        assert_ne!(c1.chain_digest(), c2.chain_digest());
    }

    // ---- Lineage preservation ----

    #[test]
    fn lineage_preserves_adapter_identity() {
        let mut builder = ChainBuilder::new("lineage", "");
        builder.step(success_result("fetch_json", "network.fetch", "wasi-http", "{}", 100)).unwrap();
        builder.step(success_result("write_json", "filesystem.write", "wasi-filesystem", "ok", 5)).unwrap();
        builder.step(success_result("hash_file", "filesystem.read", "wasi-filesystem", "abc", 2)).unwrap();
        let chain = builder.finish();

        // Each step preserves its adapter
        assert_eq!(chain.steps[0].result.metadata.adapter, "wasi-http");
        assert_eq!(chain.steps[1].result.metadata.adapter, "wasi-filesystem");
        assert_eq!(chain.steps[2].result.metadata.adapter, "wasi-filesystem");
    }

    #[test]
    fn lineage_preserves_input_output_digests() {
        let mut builder = ChainBuilder::new("digests", "initial");
        builder.step(success_result("op1", "cap", "a", "output1", 10)).unwrap();
        builder.step(success_result("op2", "cap", "a", "output2", 20)).unwrap();
        let chain = builder.finish();

        // Step 0 input is "initial" (chain start)
        assert_eq!(chain.steps[0].input_digest, digest("initial"));
        // Step 0 output is "output1"
        assert_eq!(chain.steps[0].output_digest, digest("output1"));
        // Step 1 input is "output1" (previous output)
        assert_eq!(chain.steps[1].input_digest, digest("output1"));
        // Step 1 output is "output2"
        assert_eq!(chain.steps[1].output_digest, digest("output2"));
    }

    // ---- Duration accumulation ----

    #[test]
    fn total_duration_accumulates() {
        let mut builder = ChainBuilder::new("timing", "");
        builder.step(success_result("a", "c", "x", "d", 100)).unwrap();
        builder.step(success_result("b", "c", "x", "d", 50)).unwrap();
        builder.step(success_result("c", "c", "x", "d", 25)).unwrap();
        let chain = builder.finish();

        assert_eq!(chain.total_duration_ms, 175);
    }

    // ---- Explain output ----

    #[test]
    fn explain_is_readable() {
        let mut builder = ChainBuilder::new("explain-test", "");
        builder.step(success_result("fetch_json", "network.fetch", "wasi-http", "{}", 150)).unwrap();
        builder.step(success_result("write_json", "filesystem.write", "wasi-filesystem", "ok", 5)).unwrap();
        let chain = builder.finish();

        let explain = chain.explain();
        assert!(explain.contains("explain-test"));
        assert!(explain.contains("2 steps"));
        assert!(explain.contains("fetch_json"));
        assert!(explain.contains("write_json"));
        assert!(explain.contains("completed"));
    }

    #[test]
    fn explain_shows_failure() {
        let mut builder = ChainBuilder::new("fail-explain", "");
        builder.step(success_result("op1", "cap", "a", "ok", 10)).unwrap();
        let _ = builder.step(error_result("op2", "cap",
            CanonicalError::NotFoundPath { path: "/missing".into() }));
        let chain = builder.finish();

        let explain = chain.explain();
        assert!(explain.contains("failed at step 1"));
    }
}
