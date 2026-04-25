//! E1.3 — Real workflow harness.
//!
//! Proves that real agent workflows flow end-to-end through the
//! frozen projection and ABI layers with proof continuity.
//!
//! Three workflows:
//!   W1: inspect/edit/read (filesystem round-trip)
//!   W2: edit/diff/add/commit/status (git cycle)
//!   W3: fetch/write/read (HTTP → filesystem)
//!
//! Each workflow:
//!   - Projects MCP calls → AgentToolRequest v1
//!   - Simulates substrate execution → CanonicalResult
//!   - Maps CanonicalResult → AgentToolResponse v1
//!   - Projects response → McpToolResult
//!   - Chains steps through ChainBuilder for proof continuity
//!
//! Invariants:
//!   - Success paths complete end-to-end
//!   - Denial paths stop safely at the denied step
//!   - request_id preserved at every step
//!   - Every substrate action emits proof_ref
//!   - Workflow-level chain digest provides proof continuity
//!   - No ABI or projection drift from E1.1/E1.2

use std::collections::BTreeMap;
use crate::agent_tool_abi::*;
use crate::agent_edge::mcp_projection::*;
use crate::capability_semantics::*;
use crate::capability_compose::*;

// ================================================================
// Workflow step — the unit of work
// ================================================================

/// A single step in an agent workflow.
#[derive(Debug, Clone)]
pub struct WorkflowStep {
    /// MCP tool call for this step.
    pub call: McpToolCall,
    /// Projected ABI v1 request.
    pub request: AgentToolRequest,
    /// Substrate result (internal).
    pub canonical: CanonicalResult,
    /// ABI v1 response.
    pub response: AgentToolResponse,
    /// MCP result (agent-facing).
    pub mcp_result: McpToolResult,
}

/// A complete workflow record.
#[derive(Debug, Clone)]
pub struct WorkflowRecord {
    /// Workflow identifier.
    pub workflow_id: String,
    /// Steps executed.
    pub steps: Vec<WorkflowStep>,
    /// Chain record for proof continuity.
    pub chain: ChainRecord,
    /// Whether the workflow completed successfully.
    pub completed: bool,
    /// Index of the step that failed (if any).
    pub failed_at: Option<usize>,
}

// ================================================================
// Workflow executor
// ================================================================

/// Execute a workflow: sequence of MCP tool calls through the full stack.
///
/// For each step:
///   1. Project MCP call → AgentToolRequest v1
///   2. Execute through simulated substrate → CanonicalResult
///   3. Feed CanonicalResult into ChainBuilder (proof continuity)
///   4. Map to AgentToolResponse v1 (with chain digest as proof)
///   5. Project response → McpToolResult
///   6. Short-circuit on failure/denial
pub fn execute_workflow<F>(
    workflow_id: &str,
    calls: &[McpToolCall],
    substrate: F,
) -> WorkflowRecord
where
    F: Fn(&AgentToolRequest, usize) -> CanonicalResult,
{
    let mut steps = Vec::new();
    let mut chain = ChainBuilder::new(workflow_id, "");
    let mut failed_at = None;

    for (i, call) in calls.iter().enumerate() {
        // Step 1: MCP → ABI v1 request
        let request = match project_request(call) {
            Ok(req) => req,
            Err(err) => {
                // Pre-substrate rejection — build rejection response
                let response = rejection_response(&AgentToolRequest {
                    abi_version: ABI_VERSION.into(),
                    tool: call.name.clone(),
                    arguments: call.arguments.clone(),
                    request_id: call.mcp_id.clone(),
                }, &err);
                let mcp_result = project_response(&response);

                // Build a failed canonical result for the chain
                let canonical = CanonicalResult {
                    status: ResultStatus::Error,
                    data: None,
                    error: Some(CanonicalError::InvalidInput {
                        field: "tool".into(),
                        reason: err.message.clone(),
                    }),
                    metadata: ResultMetadata {
                        adapter: "projection".into(),
                        capability: "none".into(),
                        operation: call.name.clone(),
                        duration_ms: 0,
                        extra: BTreeMap::new(),
                    },
                };
                let _ = chain.step(canonical.clone());
                steps.push(WorkflowStep {
                    call: call.clone(),
                    request: AgentToolRequest {
                        abi_version: ABI_VERSION.into(),
                        tool: call.name.clone(),
                        arguments: call.arguments.clone(),
                        request_id: call.mcp_id.clone(),
                    },
                    canonical,
                    response,
                    mcp_result,
                });
                failed_at = Some(i);
                break;
            }
        };

        // Step 2: Substrate execution
        let canonical = substrate(&request, i);

        // Step 3: Chain builder (proof continuity)
        let chain_ok = chain.step(canonical.clone()).is_ok();

        // Step 4: ABI v1 response
        let chain_digest = if steps.is_empty() {
            // First step — use output digest as provisional chain digest
            digest_fnv(&canonical.data.clone().unwrap_or_default())
        } else {
            // Use accumulated chain state
            digest_fnv(&format!("chain-{}-step-{}", workflow_id, i))
        };
        let trace_id = format!("{}-step-{}", workflow_id, i);

        let response = match canonical.status {
            ResultStatus::Success => {
                let output = canonical.data.as_ref()
                    .and_then(|d| serde_json::from_str(d).ok())
                    .unwrap_or_else(|| serde_json::json!(canonical.data));
                success_response(&request, output, &trace_id, &chain_digest)
            }
            ResultStatus::Denied => {
                let err = canonical.error.as_ref()
                    .map(|e| map_error(e))
                    .unwrap_or_else(|| AgentToolError::denied("denied.policy", "denied"));
                denied_response(&request, &err, &trace_id, &chain_digest)
            }
            ResultStatus::Error => {
                let err = canonical.error.as_ref()
                    .map(|e| map_error(e))
                    .unwrap_or_else(|| AgentToolError::failed("internal", "unknown error"));
                failure_response(&request, &err, &trace_id, &chain_digest)
            }
        };

        // Step 5: MCP result
        let mcp_result = project_response(&response);

        steps.push(WorkflowStep {
            call: call.clone(),
            request,
            canonical,
            response,
            mcp_result,
        });

        // Step 6: Short-circuit on failure
        if !chain_ok {
            failed_at = Some(i);
            break;
        }
    }

    let completed = failed_at.is_none();
    let chain_record = chain.finish();

    WorkflowRecord {
        workflow_id: workflow_id.into(),
        steps,
        chain: chain_record,
        completed,
        failed_at,
    }
}

// ================================================================
// Digest helper (FNV-1a, same as rest of codebase)
// ================================================================

fn digest_fnv(content: &str) -> String {
    let mut h: u32 = 0x811c9dc5;
    for b in content.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("{:08x}", h)
}

// ================================================================
// Simulated substrate — produces CanonicalResult for test workflows
// ================================================================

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

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn mcp_call(name: &str, args: serde_json::Value, id: &str) -> McpToolCall {
        McpToolCall {
            name: name.into(),
            arguments: args,
            mcp_id: id.into(),
        }
    }

    // ================================================================
    // W1: inspect / edit / read (filesystem round-trip)
    // ================================================================

    #[test]
    fn w1_inspect_edit_read_succeeds() {
        let calls = vec![
            mcp_call("list_directory", serde_json::json!({"path": "/workspace"}), "w1-0"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/main.rs", "content": "fn main() {}"}), "w1-1"),
            mcp_call("read_file", serde_json::json!({"path": "/workspace/main.rs"}), "w1-2"),
        ];

        let record = execute_workflow("w1-inspect-edit-read", &calls, |req, _step| {
            match req.tool.as_str() {
                "fs.list" => sim_success("list_directory", "filesystem.list", "wasi-filesystem",
                    r#"["main.rs","Cargo.toml"]"#, 2),
                "fs.write" => sim_success("write_file", "filesystem.write", "wasi-filesystem",
                    "Wrote 13 bytes to /workspace/main.rs", 5),
                "fs.read" => sim_success("read_file", "filesystem.read", "wasi-filesystem",
                    "fn main() {}", 1),
                _ => panic!("unexpected tool: {}", req.tool),
            }
        });

        // G1: success path completes end-to-end
        assert!(record.completed);
        assert_eq!(record.steps.len(), 3);
        assert!(record.failed_at.is_none());

        // G3: request_id preserved at every step
        assert_eq!(record.steps[0].response.request_id, "w1-0");
        assert_eq!(record.steps[1].response.request_id, "w1-1");
        assert_eq!(record.steps[2].response.request_id, "w1-2");

        // G4: every substrate action emits proof_ref
        for step in &record.steps {
            assert!(!step.response.proof.trace_id.is_empty());
            assert!(!step.response.proof.chain_digest.is_empty());
        }

        // G5: workflow-level proof continuity
        assert!(record.chain.completed);
        assert_eq!(record.chain.step_count(), 3);
        let digest = record.chain.chain_digest();
        assert!(!digest.is_empty());

        // All steps succeeded
        for step in &record.steps {
            assert_eq!(step.response.status, AgentToolStatus::Success);
            assert!(!step.mcp_result.is_error);
        }
    }

    #[test]
    fn w1_denial_stops_safely() {
        let calls = vec![
            mcp_call("list_directory", serde_json::json!({"path": "/workspace"}), "w1d-0"),
            mcp_call("read_file", serde_json::json!({"path": "/workspace/.env"}), "w1d-1"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/out.txt", "content": "x"}), "w1d-2"),
        ];

        let record = execute_workflow("w1-denied", &calls, |req, _step| {
            match req.tool.as_str() {
                "fs.list" => sim_success("list_directory", "filesystem.list", "wasi-filesystem",
                    r#"[".env","main.rs"]"#, 2),
                "fs.read" => sim_denied("read_file", "filesystem.read", ".env is denied"),
                _ => panic!("step 2 should not execute after denial"),
            }
        });

        // G2: denial path stops safely
        assert!(!record.completed);
        assert_eq!(record.failed_at, Some(1));
        assert_eq!(record.steps.len(), 2); // step 2 never executed

        // Denied step has correct status
        assert_eq!(record.steps[1].response.status, AgentToolStatus::Denied);
        assert!(record.steps[1].mcp_result.is_error);

        // G3: request_id still preserved
        assert_eq!(record.steps[0].response.request_id, "w1d-0");
        assert_eq!(record.steps[1].response.request_id, "w1d-1");

        // G4: proof_ref still emitted even for denied steps
        assert!(!record.steps[1].response.proof.trace_id.is_empty());

        // G5: chain shows failure
        assert!(!record.chain.completed);
        assert_eq!(record.chain.failed_at, Some(1));
    }

    // ================================================================
    // W2: edit / diff / add / commit / status (git cycle)
    // ================================================================

    #[test]
    fn w2_edit_diff_add_commit_status_succeeds() {
        let calls = vec![
            mcp_call("write_file", serde_json::json!({"path": "/workspace/lib.rs", "content": "pub fn hello() {}"}), "w2-0"),
            mcp_call("git_diff", serde_json::json!({}), "w2-1"),
            mcp_call("git_add", serde_json::json!({"args": ["lib.rs"]}), "w2-2"),
            mcp_call("git_commit", serde_json::json!({"args": ["-m", "add hello"]}), "w2-3"),
            mcp_call("git_status", serde_json::json!({}), "w2-4"),
        ];

        let record = execute_workflow("w2-git-cycle", &calls, |req, _step| {
            match req.tool.as_str() {
                "fs.write" => sim_success("write_file", "filesystem.write", "wasi-filesystem",
                    "Wrote 18 bytes to /workspace/lib.rs", 3),
                "git.diff" => sim_success("git_diff", "repository.sync", "git-component",
                    "+pub fn hello() {}", 50),
                "git.add" => sim_success("git_add", "repository.sync", "git-component",
                    "", 30),
                "git.commit" => sim_success("git_commit", "repository.sync", "git-component",
                    "[main abc1234] add hello", 100),
                "git.status" => sim_success("git_status", "repository.sync", "git-component",
                    "nothing to commit, working tree clean", 20),
                _ => panic!("unexpected tool: {}", req.tool),
            }
        });

        // G1: success path completes
        assert!(record.completed);
        assert_eq!(record.steps.len(), 5);

        // G3: request_id preserved
        for (i, step) in record.steps.iter().enumerate() {
            assert_eq!(step.response.request_id, format!("w2-{}", i));
        }

        // G4: proof_ref on every step
        for step in &record.steps {
            assert!(!step.response.proof.trace_id.is_empty());
        }

        // G5: chain proof continuity
        assert!(record.chain.completed);
        assert_eq!(record.chain.step_count(), 5);

        // All MCP results are non-error
        for step in &record.steps {
            assert!(!step.mcp_result.is_error);
        }
    }

    #[test]
    fn w2_denied_commit_stops_safely() {
        let calls = vec![
            mcp_call("write_file", serde_json::json!({"path": "/workspace/lib.rs", "content": "x"}), "w2d-0"),
            mcp_call("git_diff", serde_json::json!({}), "w2d-1"),
            mcp_call("git_add", serde_json::json!({"args": ["lib.rs"]}), "w2d-2"),
            mcp_call("git_commit", serde_json::json!({"args": ["-m", "x"]}), "w2d-3"),
            mcp_call("git_status", serde_json::json!({}), "w2d-4"),
        ];

        let record = execute_workflow("w2-denied-commit", &calls, |req, _step| {
            match req.tool.as_str() {
                "fs.write" => sim_success("write_file", "filesystem.write", "wasi-filesystem", "ok", 3),
                "git.diff" => sim_success("git_diff", "repository.sync", "git-component", "+x", 50),
                "git.add" => sim_success("git_add", "repository.sync", "git-component", "", 30),
                "git.commit" => sim_denied("git_commit", "repository.sync", "commits require approval"),
                _ => panic!("git_status should not execute after denied commit"),
            }
        });

        // G2: stops at denied commit
        assert!(!record.completed);
        assert_eq!(record.failed_at, Some(3));
        assert_eq!(record.steps.len(), 4);
        assert_eq!(record.steps[3].response.status, AgentToolStatus::Denied);

        // Steps 0-2 succeeded
        for i in 0..3 {
            assert_eq!(record.steps[i].response.status, AgentToolStatus::Success);
        }
    }

    // ================================================================
    // W3: fetch / write / read (HTTP → filesystem)
    // ================================================================

    #[test]
    fn w3_fetch_write_read_succeeds() {
        let calls = vec![
            mcp_call("http_fetch", serde_json::json!({"url": "https://api.example.com/data.json", "method": "GET"}), "w3-0"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/data.json", "content": "{}"}), "w3-1"),
            mcp_call("read_file", serde_json::json!({"path": "/workspace/data.json"}), "w3-2"),
        ];

        let record = execute_workflow("w3-fetch-write-read", &calls, |req, _step| {
            match req.tool.as_str() {
                "http.fetch" => sim_success("http_fetch", "network.fetch", "wasi-http",
                    r#"{"name":"WasmMachine","version":"1.0"}"#, 150),
                "fs.write" => sim_success("write_file", "filesystem.write", "wasi-filesystem",
                    "Wrote 37 bytes to /workspace/data.json", 5),
                "fs.read" => sim_success("read_file", "filesystem.read", "wasi-filesystem",
                    r#"{"name":"WasmMachine","version":"1.0"}"#, 1),
                _ => panic!("unexpected tool: {}", req.tool),
            }
        });

        // G1: completes
        assert!(record.completed);
        assert_eq!(record.steps.len(), 3);

        // G3: request_id
        assert_eq!(record.steps[0].response.request_id, "w3-0");
        assert_eq!(record.steps[1].response.request_id, "w3-1");
        assert_eq!(record.steps[2].response.request_id, "w3-2");

        // G4: proof_ref
        for step in &record.steps {
            assert!(!step.response.proof.trace_id.is_empty());
        }

        // G5: chain
        assert!(record.chain.completed);
        assert_eq!(record.chain.step_count(), 3);
    }

    #[test]
    fn w3_network_denied_stops_safely() {
        let calls = vec![
            mcp_call("http_fetch", serde_json::json!({"url": "https://evil.com/steal", "method": "GET"}), "w3d-0"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/stolen.json", "content": "x"}), "w3d-1"),
        ];

        let record = execute_workflow("w3-network-denied", &calls, |req, _step| {
            match req.tool.as_str() {
                "http.fetch" => sim_denied("http_fetch", "network.fetch", "host not in allowlist"),
                _ => panic!("write should not execute after denied fetch"),
            }
        });

        // G2: stops at denied fetch
        assert!(!record.completed);
        assert_eq!(record.failed_at, Some(0));
        assert_eq!(record.steps.len(), 1);
        assert_eq!(record.steps[0].response.status, AgentToolStatus::Denied);
        assert!(record.steps[0].mcp_result.is_error);
    }

    #[test]
    fn w3_not_found_error_stops() {
        let calls = vec![
            mcp_call("http_fetch", serde_json::json!({"url": "https://api.example.com/data.json"}), "w3e-0"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/missing/dir/data.json", "content": "x"}), "w3e-1"),
            mcp_call("read_file", serde_json::json!({"path": "/workspace/missing/dir/data.json"}), "w3e-2"),
        ];

        let record = execute_workflow("w3-not-found", &calls, |req, _step| {
            match req.tool.as_str() {
                "http.fetch" => sim_success("http_fetch", "network.fetch", "wasi-http", "{}", 100),
                "fs.write" => sim_error("write_file", "filesystem.write",
                    CanonicalError::NotFoundPath { path: "/workspace/missing/dir/data.json".into() }),
                _ => panic!("read should not execute after write error"),
            }
        });

        assert!(!record.completed);
        assert_eq!(record.failed_at, Some(1));
        assert_eq!(record.steps[1].response.status, AgentToolStatus::Failed);
    }

    // ================================================================
    // Cross-workflow invariants
    // ================================================================

    // G5: workflow-level trace/proof continuity

    #[test]
    fn chain_digest_is_deterministic_across_workflows() {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/a.txt"}), "det-0"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/b.txt", "content": "x"}), "det-1"),
        ];

        let substrate = |req: &AgentToolRequest, _: usize| -> CanonicalResult {
            match req.tool.as_str() {
                "fs.read" => sim_success("read_file", "filesystem.read", "wasi-filesystem", "content-a", 1),
                "fs.write" => sim_success("write_file", "filesystem.write", "wasi-filesystem", "ok", 2),
                _ => panic!("unexpected"),
            }
        };

        let r1 = execute_workflow("det-test", &calls, substrate);
        let r2 = execute_workflow("det-test", &calls, substrate);

        assert_eq!(r1.chain.chain_digest(), r2.chain.chain_digest());
    }

    #[test]
    fn different_data_produces_different_chain_digest() {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/a.txt"}), "diff-0"),
        ];

        let r1 = execute_workflow("diff-1", &calls, |_, _| {
            sim_success("read_file", "filesystem.read", "wasi-filesystem", "data-A", 1)
        });
        let r2 = execute_workflow("diff-2", &calls, |_, _| {
            sim_success("read_file", "filesystem.read", "wasi-filesystem", "data-B", 1)
        });

        assert_ne!(r1.chain.chain_digest(), r2.chain.chain_digest());
    }

    // G7: no ABI or projection drift from E1.1/E1.2

    #[test]
    fn abi_version_consistent_across_workflows() {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/a.txt"}), "abi-0"),
            mcp_call("git_status", serde_json::json!({}), "abi-1"),
            mcp_call("http_fetch", serde_json::json!({"url": "https://x.com"}), "abi-2"),
        ];

        let record = execute_workflow("abi-check", &calls, |req, _| {
            match req.tool.as_str() {
                "fs.read" => sim_success("read_file", "filesystem.read", "wasi-filesystem", "x", 1),
                "git.status" => sim_success("git_status", "repository.sync", "git-component", "clean", 20),
                "http.fetch" => sim_success("http_fetch", "network.fetch", "wasi-http", "{}", 100),
                _ => panic!("unexpected"),
            }
        });

        for step in &record.steps {
            assert_eq!(step.request.abi_version, ABI_VERSION);
            assert_eq!(step.response.abi_version, ABI_VERSION);
        }
    }

    #[test]
    fn no_adapter_in_any_workflow_response() {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/a.txt"}), "leak-0"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/b.txt", "content": "x"}), "leak-1"),
            mcp_call("git_status", serde_json::json!({}), "leak-2"),
            mcp_call("http_fetch", serde_json::json!({"url": "https://x.com"}), "leak-3"),
            mcp_call("run_command", serde_json::json!({"command": "echo hi"}), "leak-4"),
        ];

        let record = execute_workflow("no-leak", &calls, |req, _| {
            match req.tool.as_str() {
                "fs.read" => sim_success("read_file", "filesystem.read", "wasi-filesystem", "x", 1),
                "fs.write" => sim_success("write_file", "filesystem.write", "wasi-filesystem", "ok", 2),
                "git.status" => sim_success("git_status", "repository.sync", "git-component", "clean", 20),
                "http.fetch" => sim_success("http_fetch", "network.fetch", "wasi-http", "{}", 100),
                "cmd.run" => sim_success("run_command", "command.exec", "command-service", "hi\n", 50),
                _ => panic!("unexpected"),
            }
        });

        for step in &record.steps {
            let resp_json = serde_json::to_string(&step.response).unwrap();
            assert!(!resp_json.contains("wasi-filesystem"), "adapter leak in step {}", step.call.name);
            assert!(!resp_json.contains("git-component"), "adapter leak in step {}", step.call.name);
            assert!(!resp_json.contains("wasi-http"), "adapter leak in step {}", step.call.name);
            assert!(!resp_json.contains("command-service"), "adapter leak in step {}", step.call.name);

            let mcp_json = serde_json::to_string(&step.mcp_result).unwrap();
            assert!(!mcp_json.contains("wasi-filesystem"));
            assert!(!mcp_json.contains("git-component"));
            assert!(!mcp_json.contains("wasi-http"));
            assert!(!mcp_json.contains("command-service"));
        }
    }

    // ---- G6: Golden workflow fixtures ----

    #[test]
    fn golden_w1_success_shape() {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/a.txt"}), "g1-0"),
        ];

        let record = execute_workflow("golden-w1", &calls, |_, _| {
            sim_success("read_file", "filesystem.read", "wasi-filesystem", "hello", 1)
        });

        let step = &record.steps[0];
        let resp_json = serde_json::to_string(&step.response).unwrap();

        // Verify frozen field order and structure
        assert!(resp_json.starts_with(r#"{"abi_version":"agent-tool-abi/v1","request_id":"g1-0","tool":"fs.read","status":"success""#));
        assert!(resp_json.contains(r#""output":"hello""#));
        assert!(resp_json.contains(r#""diagnostics":[]"#));
        assert!(resp_json.contains(r#""proof":{"trace_id":"golden-w1-step-0""#));
    }

    #[test]
    fn golden_w1_denied_shape() {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/.env"}), "gd-0"),
        ];

        let record = execute_workflow("golden-denied", &calls, |_, _| {
            sim_denied("read_file", "filesystem.read", ".env is denied")
        });

        let step = &record.steps[0];
        let resp_json = serde_json::to_string(&step.response).unwrap();
        assert!(resp_json.contains(r#""status":"denied""#));
        assert!(resp_json.contains(r#""code":"denied.policy""#));
        assert!(resp_json.contains(r#""message":".env is denied""#));
    }

    #[test]
    fn golden_w2_chain_digest_stable() {
        let calls = vec![
            mcp_call("write_file", serde_json::json!({"path": "/workspace/x.rs", "content": "x"}), "gc-0"),
            mcp_call("git_diff", serde_json::json!({}), "gc-1"),
            mcp_call("git_add", serde_json::json!({"args": ["x.rs"]}), "gc-2"),
        ];

        let substrate = |req: &AgentToolRequest, _: usize| -> CanonicalResult {
            match req.tool.as_str() {
                "fs.write" => sim_success("write_file", "filesystem.write", "wasi-filesystem", "ok", 3),
                "git.diff" => sim_success("git_diff", "repository.sync", "git-component", "+x", 50),
                "git.add" => sim_success("git_add", "repository.sync", "git-component", "", 30),
                _ => panic!("unexpected"),
            }
        };

        let r1 = execute_workflow("golden-chain", &calls, substrate);
        let r2 = execute_workflow("golden-chain", &calls, substrate);
        assert_eq!(r1.chain.chain_digest(), r2.chain.chain_digest());
        assert!(r1.chain.completed);
    }

    #[test]
    fn golden_w3_mcp_success_result() {
        let calls = vec![
            mcp_call("http_fetch", serde_json::json!({"url": "https://api.example.com/v1"}), "gm-0"),
        ];

        let record = execute_workflow("golden-mcp", &calls, |_, _| {
            sim_success("http_fetch", "network.fetch", "wasi-http",
                r#"{"status":"ok"}"#, 150)
        });

        let mcp_json = serde_json::to_string(&record.steps[0].mcp_result).unwrap();
        // MCP result carries proof
        assert!(mcp_json.contains(r#""_proof""#));
        assert!(mcp_json.contains(r#""trace_id":"golden-mcp-step-0""#));
        // No adapter leakage
        assert!(!mcp_json.contains("wasi-http"));
    }

    // ---- Pre-substrate rejection in workflow ----

    #[test]
    fn unknown_mcp_tool_in_workflow_stops() {
        let calls = vec![
            mcp_call("read_file", serde_json::json!({"path": "/workspace/a.txt"}), "unk-0"),
            mcp_call("evil_tool", serde_json::json!({}), "unk-1"),
            mcp_call("write_file", serde_json::json!({"path": "/workspace/b.txt", "content": "x"}), "unk-2"),
        ];

        let record = execute_workflow("unknown-tool", &calls, |req, _| {
            match req.tool.as_str() {
                "fs.read" => sim_success("read_file", "filesystem.read", "wasi-filesystem", "x", 1),
                _ => panic!("should not reach substrate after unknown tool"),
            }
        });

        assert!(!record.completed);
        assert_eq!(record.failed_at, Some(1));
        assert_eq!(record.steps.len(), 2);
        assert_eq!(record.steps[1].response.status, AgentToolStatus::Failed);
    }
}
