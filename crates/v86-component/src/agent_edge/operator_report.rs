//! E1.4 — Operator UX: human-readable workflow reports.
//!
//! Makes governed agent execution inspectable by operators without
//! changing ABI, projection, or substrate semantics.
//!
//! Two output modes:
//!   - Human-readable summary (for stderr / terminal)
//!   - Structured JSON report (for machines / log aggregators)
//!
//! Invariants:
//!   - No adapter identity in output unless debug mode is explicit
//!   - Denied summaries identify policy, capability, tool, request_id
//!   - Failed summaries identify tool, request_id, error class
//!   - proof_ref and chain_digest printed consistently
//!   - JSON output is deterministic and stable
//!   - stderr/stdout separation: human summaries → stderr, JSON → stdout

use crate::agent_tool_abi::*;
use crate::agent_edge::workflow_harness::*;

// ================================================================
// Report verbosity
// ================================================================

/// Controls what appears in operator output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verbosity {
    /// Minimal: outcome + proof only.
    Quiet,
    /// Default: step-by-step summary.
    Normal,
    /// Debug: includes adapter identity (internal detail).
    Debug,
}

// ================================================================
// Human-readable summary (stderr)
// ================================================================

/// Render a workflow record as a human-readable summary.
///
/// This is the operator's primary view of what happened.
/// No adapter identity unless verbosity is Debug.
pub fn workflow_summary(record: &WorkflowRecord, verbosity: Verbosity) -> String {
    let mut lines = Vec::new();

    // Header
    let outcome = if record.completed { "completed" } else { "failed" };
    lines.push(format!("workflow: {} [{}] ({} steps)",
        record.workflow_id, outcome, record.steps.len()));

    // Steps
    if verbosity != Verbosity::Quiet {
        for (i, step) in record.steps.iter().enumerate() {
            lines.push(format_step(i, step, verbosity));
        }
    }

    // Proof
    let chain_digest = record.chain.chain_digest();
    lines.push(format!("chain_digest: {}", chain_digest));

    // Failure detail
    if let Some(idx) = record.failed_at {
        let step = &record.steps[idx];
        lines.push(format_failure_detail(idx, step));
    }

    lines.join("\n")
}

fn format_step(index: usize, step: &WorkflowStep, verbosity: Verbosity) -> String {
    let status = step.response.status.name();
    let tool = &step.response.tool;
    let req_id = &step.response.request_id;
    let trace_id = &step.response.proof.trace_id;

    let base = format!("  [{}] {} {} (request_id={}, trace_id={})",
        index, tool, status, req_id, trace_id);

    match verbosity {
        Verbosity::Debug => {
            // Debug mode: include adapter identity
            let adapter = &step.canonical.metadata.adapter;
            let cap = &step.canonical.metadata.capability;
            let ms = step.canonical.metadata.duration_ms;
            format!("{} [adapter={}, capability={}, {}ms]", base, adapter, cap, ms)
        }
        _ => base,
    }
}

fn format_failure_detail(index: usize, step: &WorkflowStep) -> String {
    let tool = &step.response.tool;
    let req_id = &step.response.request_id;

    match step.response.status {
        AgentToolStatus::Denied => {
            let diag = step.response.diagnostics.first();
            let code = diag.map(|d| d.code.as_str()).unwrap_or("unknown");
            let msg = diag.map(|d| d.message.as_str()).unwrap_or("no detail");
            let cap = capability_for_tool(tool).unwrap_or("unknown");
            format!("denied: step={} tool={} capability={} request_id={} code={} reason={}",
                index, tool, cap, req_id, code, msg)
        }
        AgentToolStatus::Failed => {
            let diag = step.response.diagnostics.first();
            let code = diag.map(|d| d.code.as_str()).unwrap_or("unknown");
            let msg = diag.map(|d| d.message.as_str()).unwrap_or("no detail");
            format!("failed: step={} tool={} request_id={} error={} detail={}",
                index, tool, req_id, code, msg)
        }
        AgentToolStatus::Success => {
            // Should not happen for a failed step, but handle gracefully
            format!("step {} succeeded unexpectedly", index)
        }
    }
}

// ================================================================
// Structured JSON report (stdout)
// ================================================================

/// Structured workflow report for machine consumption.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorkflowReport {
    pub workflow_id: String,
    pub completed: bool,
    pub step_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<usize>,
    pub chain_digest: String,
    pub total_duration_ms: u64,
    pub steps: Vec<StepReport>,
}

/// Report for a single workflow step.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StepReport {
    pub index: usize,
    pub tool: String,
    pub status: String,
    pub request_id: String,
    pub trace_id: String,
    pub chain_digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<DiagnosticReport>,
}

/// Diagnostic entry in a step report.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiagnosticReport {
    pub level: String,
    pub code: String,
    pub message: String,
}

/// Generate a structured JSON report from a workflow record.
///
/// This is deterministic: identical records produce identical JSON.
/// No adapter identity appears in the report.
pub fn workflow_report(record: &WorkflowRecord) -> WorkflowReport {
    let steps = record.steps.iter().enumerate().map(|(i, step)| {
        StepReport {
            index: i,
            tool: step.response.tool.clone(),
            status: step.response.status.name().into(),
            request_id: step.response.request_id.clone(),
            trace_id: step.response.proof.trace_id.clone(),
            chain_digest: step.response.proof.chain_digest.clone(),
            diagnostics: step.response.diagnostics.iter().map(|d| {
                DiagnosticReport {
                    level: format!("{:?}", d.level).to_lowercase(),
                    code: d.code.clone(),
                    message: d.message.clone(),
                }
            }).collect(),
        }
    }).collect();

    WorkflowReport {
        workflow_id: record.workflow_id.clone(),
        completed: record.completed,
        step_count: record.steps.len(),
        failed_at: record.failed_at,
        chain_digest: record.chain.chain_digest(),
        total_duration_ms: record.chain.total_duration_ms,
        steps,
    }
}

/// Render the structured report as JSON.
pub fn workflow_report_json(record: &WorkflowRecord) -> String {
    let report = workflow_report(record);
    serde_json::to_string_pretty(&report).unwrap_or_default()
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_edge::mcp_projection::McpToolCall;
    use crate::agent_edge::workflow_harness::execute_workflow;
    use crate::capability_semantics::*;
    use std::collections::BTreeMap;

    fn mcp_call(name: &str, args: serde_json::Value, id: &str) -> McpToolCall {
        McpToolCall {
            name: name.into(),
            arguments: args,
            mcp_id: id.into(),
        }
    }

    fn sim_success(op: &str, cap: &str, adapter: &str, data: &str, ms: u64) -> CanonicalResult {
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

    fn sim_denied(op: &str, cap: &str, reason: &str) -> CanonicalResult {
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

    fn sim_error(op: &str, cap: &str, err: CanonicalError) -> CanonicalResult {
        CanonicalResult {
            status: ResultStatus::Error,
            data: None,
            error: Some(err),
            metadata: ResultMetadata {
                adapter: "wasi-filesystem".into(),
                capability: cap.into(),
                operation: op.into(),
                duration_ms: 1,
                extra: BTreeMap::new(),
            },
        }
    }

    // Helper: build a success workflow
    fn success_workflow() -> WorkflowRecord {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/a.txt"}), "op-0"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/b.txt", "content": "x"}), "op-1"),
        ];
        execute_workflow("ux-success", &calls, |req, _| {
            match req.tool.as_str() {
                "fs.read" => sim_success("read_file", "filesystem.read", "wasi-filesystem", "hello", 5),
                "fs.write" => sim_success("write_file", "filesystem.write", "wasi-filesystem", "ok", 3),
                _ => panic!("unexpected"),
            }
        })
    }

    // Helper: build a denied workflow
    fn denied_workflow() -> WorkflowRecord {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/a.txt"}), "deny-0"),
            mcp_call("read_file", serde_json::json!({"path": "/workspace/.env"}), "deny-1"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/b.txt", "content": "x"}), "deny-2"),
        ];
        execute_workflow("ux-denied", &calls, |req, step| {
            match step {
                0 => sim_success("read_file", "filesystem.read", "wasi-filesystem", "ok", 2),
                1 => sim_denied("read_file", "filesystem.read", ".env denied by policy"),
                _ => panic!("should not reach step 2"),
            }
        })
    }

    // Helper: build a failed workflow
    fn failed_workflow() -> WorkflowRecord {
        let calls = vec![
            mcp_call("http_fetch", serde_json::json!({"url": "https://api.example.com"}), "fail-0"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/missing/dir/f.json", "content": "x"}), "fail-1"),
        ];
        execute_workflow("ux-failed", &calls, |req, _| {
            match req.tool.as_str() {
                "http.fetch" => sim_success("http_fetch", "network.fetch", "wasi-http", "{}", 100),
                "fs.write" => sim_error("write_file", "filesystem.write",
                    CanonicalError::NotFoundPath { path: "/workspace/missing/dir/f.json".into() }),
                _ => panic!("unexpected"),
            }
        })
    }

    // ================================================================
    // G1: success workflow summary is human-readable
    // ================================================================

    #[test]
    fn g1_success_summary_readable() {
        let record = success_workflow();
        let summary = workflow_summary(&record, Verbosity::Normal);

        assert!(summary.contains("ux-success"));
        assert!(summary.contains("[completed]"));
        assert!(summary.contains("2 steps"));
        assert!(summary.contains("fs.read"));
        assert!(summary.contains("fs.write"));
        assert!(summary.contains("success"));
        assert!(summary.contains("chain_digest:"));
    }

    #[test]
    fn g1_quiet_summary_minimal() {
        let record = success_workflow();
        let summary = workflow_summary(&record, Verbosity::Quiet);

        // Quiet mode: header + chain_digest only, no per-step lines
        assert!(summary.contains("ux-success"));
        assert!(summary.contains("chain_digest:"));
        assert!(!summary.contains("  [0]")); // no step detail
    }

    // ================================================================
    // G2: denied summary identifies policy/capability/tool/request_id
    // ================================================================

    #[test]
    fn g2_denied_summary_identifies_all() {
        let record = denied_workflow();
        let summary = workflow_summary(&record, Verbosity::Normal);

        // Must contain all four identifying fields
        assert!(summary.contains("denied:"));
        assert!(summary.contains("tool=fs.read"));
        assert!(summary.contains("capability=filesystem.read"));
        assert!(summary.contains("request_id=deny-1"));
        assert!(summary.contains("code=denied.policy"));
        assert!(summary.contains(".env denied by policy"));
    }

    // ================================================================
    // G3: failed summary identifies tool/request_id/error class
    // ================================================================

    #[test]
    fn g3_failed_summary_identifies_all() {
        let record = failed_workflow();
        let summary = workflow_summary(&record, Verbosity::Normal);

        assert!(summary.contains("failed:"));
        assert!(summary.contains("tool=fs.write"));
        assert!(summary.contains("request_id=fail-1"));
        assert!(summary.contains("error=not_found"));
    }

    // ================================================================
    // G4: proof_ref and chain_digest printed consistently
    // ================================================================

    #[test]
    fn g4_proof_ref_in_summary() {
        let record = success_workflow();
        let summary = workflow_summary(&record, Verbosity::Normal);

        // Every step has trace_id
        assert!(summary.contains("trace_id=ux-success-step-0"));
        assert!(summary.contains("trace_id=ux-success-step-1"));

        // Chain digest at end
        assert!(summary.contains("chain_digest:"));
        let chain_digest = record.chain.chain_digest();
        assert!(summary.contains(&chain_digest));
    }

    #[test]
    fn g4_proof_ref_in_json_report() {
        let record = success_workflow();
        let report = workflow_report(&record);

        assert!(!report.chain_digest.is_empty());
        for step in &report.steps {
            assert!(!step.trace_id.is_empty());
            assert!(!step.chain_digest.is_empty());
        }
    }

    // ================================================================
    // G5: JSON output remains stable for machines
    // ================================================================

    #[test]
    fn g5_json_report_deterministic() {
        let r1 = success_workflow();
        let r2 = success_workflow();
        let j1 = workflow_report_json(&r1);
        let j2 = workflow_report_json(&r2);
        assert_eq!(j1, j2);
    }

    #[test]
    fn g5_json_report_roundtrip() {
        let record = success_workflow();
        let json = workflow_report_json(&record);
        let parsed: WorkflowReport = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.workflow_id, "ux-success");
        assert!(parsed.completed);
        assert_eq!(parsed.step_count, 2);
        assert_eq!(parsed.steps.len(), 2);
    }

    #[test]
    fn g5_denied_json_report_has_diagnostics() {
        let record = denied_workflow();
        let report = workflow_report(&record);

        assert!(!report.completed);
        assert_eq!(report.failed_at, Some(1));

        let denied_step = &report.steps[1];
        assert_eq!(denied_step.status, "denied");
        assert!(!denied_step.diagnostics.is_empty());
        assert_eq!(denied_step.diagnostics[0].code, "denied.policy");
    }

    #[test]
    fn g5_failed_json_report_has_diagnostics() {
        let record = failed_workflow();
        let report = workflow_report(&record);

        assert!(!report.completed);
        let failed_step = &report.steps[1];
        assert_eq!(failed_step.status, "failed");
        assert!(!failed_step.diagnostics.is_empty());
        assert_eq!(failed_step.diagnostics[0].code, "not_found");
    }

    #[test]
    fn g5_golden_success_report_shape() {
        let record = success_workflow();
        let json = workflow_report_json(&record);

        // Verify key fields present and in correct structure
        assert!(json.contains(r#""workflow_id": "ux-success""#));
        assert!(json.contains(r#""completed": true"#));
        assert!(json.contains(r#""step_count": 2"#));
        assert!(json.contains(r#""chain_digest":"#));
        assert!(json.contains(r#""tool": "fs.read""#));
        assert!(json.contains(r#""tool": "fs.write""#));
        assert!(json.contains(r#""status": "success""#));
        assert!(json.contains(r#""request_id": "op-0""#));
        assert!(json.contains(r#""request_id": "op-1""#));

        // No failed_at in success report
        assert!(!json.contains("failed_at"));
    }

    #[test]
    fn g5_golden_denied_report_shape() {
        let record = denied_workflow();
        let json = workflow_report_json(&record);

        assert!(json.contains(r#""completed": false"#));
        assert!(json.contains(r#""failed_at": 1"#));
        assert!(json.contains(r#""status": "denied""#));
        assert!(json.contains(r#""code": "denied.policy""#));
    }

    // ================================================================
    // G6: stderr/stdout separation is deterministic
    // ================================================================

    #[test]
    fn g6_summary_and_json_are_different_formats() {
        let record = success_workflow();
        let summary = workflow_summary(&record, Verbosity::Normal);
        let json = workflow_report_json(&record);

        // Summary is not valid JSON
        assert!(serde_json::from_str::<serde_json::Value>(&summary).is_err());
        // JSON is valid JSON
        assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok());
    }

    #[test]
    fn g6_summary_has_no_json_braces_at_top() {
        let record = success_workflow();
        let summary = workflow_summary(&record, Verbosity::Normal);

        // Summary starts with "workflow:", not "{"
        assert!(summary.starts_with("workflow:"));
    }

    // ================================================================
    // G7: no adapter identity unless debug mode
    // ================================================================

    #[test]
    fn g7_normal_summary_hides_adapter() {
        let record = success_workflow();
        let summary = workflow_summary(&record, Verbosity::Normal);

        assert!(!summary.contains("wasi-filesystem"));
        assert!(!summary.contains("wasi-http"));
        assert!(!summary.contains("git-component"));
        assert!(!summary.contains("command-service"));
        assert!(!summary.contains("policy-gate"));
    }

    #[test]
    fn g7_quiet_summary_hides_adapter() {
        let record = success_workflow();
        let summary = workflow_summary(&record, Verbosity::Quiet);

        assert!(!summary.contains("wasi-filesystem"));
    }

    #[test]
    fn g7_debug_summary_shows_adapter() {
        let record = success_workflow();
        let summary = workflow_summary(&record, Verbosity::Debug);

        // Debug mode explicitly includes adapter identity
        assert!(summary.contains("adapter=wasi-filesystem"));
    }

    #[test]
    fn g7_json_report_hides_adapter() {
        let record = success_workflow();
        let json = workflow_report_json(&record);

        assert!(!json.contains("wasi-filesystem"));
        assert!(!json.contains("wasi-http"));
        assert!(!json.contains("git-component"));
        assert!(!json.contains("command-service"));
    }

    #[test]
    fn g7_denied_summary_hides_adapter() {
        let record = denied_workflow();
        let summary = workflow_summary(&record, Verbosity::Normal);

        assert!(!summary.contains("policy-gate"));
    }

    #[test]
    fn g7_debug_denied_shows_adapter() {
        let record = denied_workflow();
        let summary = workflow_summary(&record, Verbosity::Debug);

        assert!(summary.contains("adapter=policy-gate"));
    }

    // ================================================================
    // Cross-cutting: all three workflow types produce valid reports
    // ================================================================

    #[test]
    fn all_workflow_types_produce_valid_reports() {
        for (name, record) in [
            ("success", success_workflow()),
            ("denied", denied_workflow()),
            ("failed", failed_workflow()),
        ] {
            // Summary renders without panic
            let summary = workflow_summary(&record, Verbosity::Normal);
            assert!(!summary.is_empty(), "{} summary empty", name);

            // JSON parses cleanly
            let json = workflow_report_json(&record);
            let parsed: WorkflowReport = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed.workflow_id, record.workflow_id,
                "{} workflow_id mismatch", name);
            assert_eq!(parsed.step_count, record.steps.len(),
                "{} step_count mismatch", name);
        }
    }
}
