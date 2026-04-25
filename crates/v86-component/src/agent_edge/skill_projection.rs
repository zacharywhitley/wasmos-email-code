//! E1.2 — Skill projection to agent tool ABI v1.
//!
//! Bridges skill descriptor calls to the frozen AgentToolRequest/Response
//! envelope. Skill bindings resolve through ABI v1 tool names, not
//! through internal tool names or capability names directly.
//!
//! Invariants:
//!   - Skill calls emit valid AgentToolRequest v1
//!   - Responses map to SkillCallResult without leaking internals
//!   - request_id preserved
//!   - proof_ref survives projection
//!   - Invalid bindings stop before substrate
//!   - No adapter identity in projected response

use crate::agent_tool_abi::*;
use crate::skill_projection::{SkillDescriptor, SkillBinding};

// ================================================================
// Internal tool name → ABI v1 tool name mapping
// ================================================================

/// Map an internal manifest tool name to the ABI v1 tool name.
///
/// The internal manifest uses names like "grep", "wm-http", "wm-git".
/// The ABI v1 uses "fs.read", "http.fetch", "git.status", etc.
/// This mapping bridges the two.
pub fn internal_to_abi_tool(internal_name: &str) -> Option<&'static str> {
    match internal_name {
        "grep"       => Some("fs.read"),
        "python"     => Some("cmd.run"),
        "wm-http"    => Some("http.fetch"),
        "wm-git"     => Some("git.status"), // default git operation
        "wm-publish" => None, // no ABI v1 mapping (brokered, not agent-facing)
        _ => None,
    }
}

/// Map an ABI v1 tool name to an internal capability kind.
/// Re-exports the ABI v1 mapping for convenience.
pub fn abi_capability(tool: &str) -> Option<&'static str> {
    capability_for_tool(tool)
}

// ================================================================
// Skill call → AgentToolRequest projection
// ================================================================

/// A skill framework's call to execute a tool.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillCall {
    /// The ABI v1 tool name (e.g., "fs.read").
    /// Skill frameworks use ABI v1 names directly.
    pub tool: String,
    /// Tool arguments.
    pub arguments: serde_json::Value,
    /// Caller-supplied request ID.
    pub request_id: String,
    /// Optional skill binding for validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<SkillBinding>,
}

/// Project a skill call into an AgentToolRequest v1.
///
/// If a binding is provided, validates that the binding's capability
/// matches the ABI v1 tool's capability. This prevents a skill
/// descriptor from being used to call a tool outside its capability.
pub fn project_skill_request(call: &SkillCall) -> Result<AgentToolRequest, AgentToolError> {
    // Validate binding capability if present
    if let Some(ref binding) = call.binding {
        let abi_cap = capability_for_tool(&call.tool).ok_or_else(|| {
            AgentToolError::invalid_request(&format!("unknown tool: {}", call.tool))
        })?;
        if binding.internal_capability != abi_cap {
            return Err(AgentToolError::denied(
                "denied.capability",
                &format!(
                    "binding capability '{}' does not match tool capability '{}'",
                    binding.internal_capability, abi_cap,
                ),
            ));
        }
    }

    let request = AgentToolRequest {
        abi_version: ABI_VERSION.into(),
        tool: call.tool.clone(),
        arguments: call.arguments.clone(),
        request_id: call.request_id.clone(),
    };

    request.validate()?;
    Ok(request)
}

// ================================================================
// AgentToolResponse → SkillCallResult projection
// ================================================================

/// Result of a skill call, projected from AgentToolResponse.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillCallResult {
    /// Whether the call succeeded.
    pub success: bool,
    /// Output data (null on failure/denial).
    pub output: serde_json::Value,
    /// Human-readable status message.
    pub message: String,
    /// Proof reference (if substrate execution occurred).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<SkillProofRef>,
}

/// Proof reference in skill result.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillProofRef {
    pub trace_id: String,
    pub chain_digest: String,
}

/// Project an AgentToolResponse into a SkillCallResult.
pub fn project_skill_response(resp: &AgentToolResponse) -> SkillCallResult {
    let (success, message) = match resp.status {
        AgentToolStatus::Success => (true, "ok".into()),
        AgentToolStatus::Denied => {
            let msg = resp.diagnostics.first()
                .map(|d| format!("{}: {}", d.code, d.message))
                .unwrap_or_else(|| "denied".into());
            (false, msg)
        }
        AgentToolStatus::Failed => {
            let msg = resp.diagnostics.first()
                .map(|d| format!("{}: {}", d.code, d.message))
                .unwrap_or_else(|| "failed".into());
            (false, msg)
        }
    };

    let proof = if !resp.proof.trace_id.is_empty() {
        Some(SkillProofRef {
            trace_id: resp.proof.trace_id.clone(),
            chain_digest: resp.proof.chain_digest.clone(),
        })
    } else {
        None
    };

    SkillCallResult {
        success,
        output: if success { resp.output.clone() } else { serde_json::Value::Null },
        message,
        proof,
    }
}

/// Build a skill rejection result for pre-substrate errors.
pub fn skill_rejection(error: &AgentToolError) -> SkillCallResult {
    SkillCallResult {
        success: false,
        output: serde_json::Value::Null,
        message: format!("{}: {}", error.code, error.message),
        proof: None,
    }
}

// ================================================================
// Skill descriptor → ABI v1 tool list projection
// ================================================================

/// Generate ABI v1 tool names from a set of skill descriptors.
///
/// Each skill descriptor's binding is checked against the ABI v1
/// tool surface. Only skills with valid ABI v1 mappings are included.
pub fn projected_abi_tools(skills: &[SkillDescriptor]) -> Vec<&'static str> {
    let mut tools = Vec::new();
    for skill in skills {
        if let Some(abi_name) = internal_to_abi_tool(&skill.binding.internal_tool) {
            if !tools.contains(&abi_name) {
                tools.push(abi_name);
            }
        }
    }
    tools.sort();
    tools
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_skill_call(tool: &str) -> SkillCall {
        SkillCall {
            tool: tool.into(),
            arguments: serde_json::json!({"path": "/workspace/test.txt"}),
            request_id: "skill-1".into(),
            binding: None,
        }
    }

    fn test_binding(internal_tool: &str, capability: &str) -> SkillBinding {
        SkillBinding {
            internal_tool: internal_tool.into(),
            internal_capability: capability.into(),
            internal_resource_class: "Filesystem".into(),
            manifest_digest: "00000000".into(),
        }
    }

    // ---- Skill → AgentToolRequest projection ----

    #[test]
    fn skill_call_projects_to_valid_request() {
        for &tool in all_tools() {
            let call = test_skill_call(tool);
            let req = project_skill_request(&call).unwrap();
            assert_eq!(req.abi_version, ABI_VERSION);
            assert_eq!(req.tool, tool);
            assert!(req.validate().is_ok());
        }
    }

    #[test]
    fn unknown_tool_rejected_at_projection() {
        let call = test_skill_call("evil.hack");
        assert!(project_skill_request(&call).is_err());
    }

    #[test]
    fn empty_request_id_rejected() {
        let call = SkillCall {
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: String::new(),
            binding: None,
        };
        assert!(project_skill_request(&call).is_err());
    }

    // ---- Binding capability validation ----

    #[test]
    fn matching_binding_accepted() {
        let call = SkillCall {
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "s1".into(),
            binding: Some(test_binding("grep", "filesystem.read")),
        };
        assert!(project_skill_request(&call).is_ok());
    }

    #[test]
    fn mismatched_binding_denied() {
        let call = SkillCall {
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "s2".into(),
            binding: Some(test_binding("grep", "command.exec")), // wrong capability
        };
        let err = project_skill_request(&call).unwrap_err();
        assert_eq!(err.status, AgentToolStatus::Denied);
        assert_eq!(err.code, "denied.capability");
    }

    // ---- Response projection ----

    #[test]
    fn success_response_projects_to_skill_result() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "s1".into(),
        };
        let resp = success_response(&req, serde_json::json!({"content": "hi"}), "t1", "d1");
        let result = project_skill_response(&resp);

        assert!(result.success);
        assert_eq!(result.message, "ok");
        assert!(result.output.get("content").is_some());
        assert!(result.proof.is_some());
    }

    #[test]
    fn denied_response_projects_correctly() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "s2".into(),
        };
        let err = AgentToolError::denied("denied.policy", "blocked");
        let resp = denied_response(&req, &err, "t2", "d2");
        let result = project_skill_response(&resp);

        assert!(!result.success);
        assert!(result.message.contains("denied.policy"));
        assert!(result.output.is_null());
        assert!(result.proof.is_some());
    }

    #[test]
    fn failed_response_projects_correctly() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "s3".into(),
        };
        let err = AgentToolError::failed("not_found", "missing");
        let resp = failure_response(&req, &err, "t3", "d3");
        let result = project_skill_response(&resp);

        assert!(!result.success);
        assert!(result.message.contains("not_found"));
    }

    // ---- request_id preserved ----

    #[test]
    fn request_id_preserved_through_skill_projection() {
        let call = SkillCall {
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "unique-skill-id-42".into(),
            binding: None,
        };
        let req = project_skill_request(&call).unwrap();
        assert_eq!(req.request_id, "unique-skill-id-42");
    }

    // ---- proof_ref survives ----

    #[test]
    fn proof_survives_skill_projection() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "cmd.run".into(),
            arguments: serde_json::json!({}),
            request_id: "s-proof".into(),
        };
        let resp = success_response(&req, serde_json::json!({}), "trace-s", "digest-s");
        let result = project_skill_response(&resp);

        let proof = result.proof.unwrap();
        assert_eq!(proof.trace_id, "trace-s");
        assert_eq!(proof.chain_digest, "digest-s");
    }

    #[test]
    fn rejection_has_no_proof() {
        let err = AgentToolError::invalid_request("bad input");
        let result = skill_rejection(&err);
        assert!(result.proof.is_none());
        assert!(!result.success);
    }

    // ---- Internal → ABI mapping ----

    #[test]
    fn internal_tools_map_to_abi() {
        assert_eq!(internal_to_abi_tool("grep"), Some("fs.read"));
        assert_eq!(internal_to_abi_tool("python"), Some("cmd.run"));
        assert_eq!(internal_to_abi_tool("wm-http"), Some("http.fetch"));
        assert_eq!(internal_to_abi_tool("wm-git"), Some("git.status"));
    }

    #[test]
    fn brokered_tools_have_no_abi_mapping() {
        assert!(internal_to_abi_tool("wm-publish").is_none());
    }

    #[test]
    fn unknown_internal_has_no_abi_mapping() {
        assert!(internal_to_abi_tool("evil-tool").is_none());
    }

    // ---- No adapter leakage ----

    #[test]
    fn no_adapter_in_skill_result() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "r".into(),
        };
        let resp = success_response(&req, serde_json::json!({"data": "ok"}), "t", "d");
        let result = project_skill_response(&resp);
        let json = serde_json::to_string(&result).unwrap();
        assert!(!json.contains("wasi-filesystem"));
        assert!(!json.contains("command-service"));
        assert!(!json.contains("git-component"));
        assert!(!json.contains("wasi-http"));
    }

    // ---- Golden fixtures ----

    #[test]
    fn golden_skill_success_result() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "golden-skill".into(),
        };
        let resp = success_response(&req, serde_json::json!({"content": "hello"}), "trace-gs", "digest-gs");
        let result = project_skill_response(&resp);
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(
            json,
            r#"{"success":true,"output":{"content":"hello"},"message":"ok","proof":{"trace_id":"trace-gs","chain_digest":"digest-gs"}}"#
        );
    }

    #[test]
    fn golden_skill_denied_result() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "denied-skill".into(),
        };
        let err = AgentToolError::denied("denied.policy", ".env blocked");
        let resp = denied_response(&req, &err, "trace-ds", "digest-ds");
        let result = project_skill_response(&resp);
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(
            json,
            r#"{"success":false,"output":null,"message":"denied.policy: .env blocked","proof":{"trace_id":"trace-ds","chain_digest":"digest-ds"}}"#
        );
    }

    // ---- JSON roundtrip ----

    #[test]
    fn skill_result_json_roundtrip() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "cmd.run".into(),
            arguments: serde_json::json!({}),
            request_id: "rt".into(),
        };
        let resp = success_response(&req, serde_json::json!({"exit_code": 0}), "t", "d");
        let result = project_skill_response(&resp);
        let json = serde_json::to_string_pretty(&result).unwrap();
        let parsed: SkillCallResult = serde_json::from_str(&json).unwrap();
        assert!(parsed.success);
        assert!(parsed.proof.is_some());
    }

    #[test]
    fn skill_call_json_roundtrip() {
        let call = test_skill_call("fs.read");
        let json = serde_json::to_string(&call).unwrap();
        let parsed: SkillCall = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.tool, "fs.read");
        assert_eq!(parsed.request_id, "skill-1");
    }
}
