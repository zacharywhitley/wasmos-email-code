//! E1.1 — Agent Tool ABI v1.
//!
//! The frozen public interface for agent tool execution.
//! Agents see this. Internals stay hidden.
//!
//! Invariants:
//!   - No adapter identity leaks into public response
//!   - No raw CanonicalResult/ExecutionTrace exposed
//!   - Unknown fields/tool names rejected
//!   - All tools map to declared capabilities
//!   - Proof reference, not proof body, in response

// ================================================================
// ABI version
// ================================================================

pub const ABI_VERSION: &str = "agent-tool-abi/v1";

// ================================================================
// E1.1.1 — Request envelope
// ================================================================

/// Public agent tool request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentToolRequest {
    pub abi_version: String,
    pub tool: String,
    pub arguments: serde_json::Value,
    pub request_id: String,
}

impl AgentToolRequest {
    /// Validate the request envelope (not the arguments).
    pub fn validate(&self) -> Result<(), AgentToolError> {
        if self.abi_version != ABI_VERSION {
            return Err(AgentToolError::invalid_request(
                &format!("unsupported abi_version: {}", self.abi_version),
            ));
        }
        if self.tool.is_empty() {
            return Err(AgentToolError::invalid_request("tool is required"));
        }
        if self.request_id.is_empty() {
            return Err(AgentToolError::invalid_request("request_id is required"));
        }
        if capability_for_tool(&self.tool).is_none() {
            return Err(AgentToolError::invalid_request(
                &format!("unknown tool: {}", self.tool),
            ));
        }
        Ok(())
    }
}

// ================================================================
// E1.1.2 — Response envelope
// ================================================================

/// Public agent tool response.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentToolResponse {
    pub abi_version: String,
    pub request_id: String,
    pub tool: String,
    pub status: AgentToolStatus,
    pub output: serde_json::Value,
    pub diagnostics: Vec<AgentDiagnostic>,
    pub proof: AgentProofRef,
}

/// Public status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentToolStatus {
    Success,
    Denied,
    Failed,
}

impl AgentToolStatus {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Denied => "denied",
            Self::Failed => "failed",
        }
    }
}

/// Structured diagnostic.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentDiagnostic {
    pub level: DiagnosticLevel,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticLevel {
    Info,
    Warning,
    Error,
}

/// Opaque proof reference.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentProofRef {
    pub trace_id: String,
    pub chain_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_path: Option<String>,
}

// ================================================================
// E1.1.3 — Agent-visible error codes
// ================================================================

/// Public error codes (subset of CanonicalError, no dotted internals).
#[derive(Debug, Clone)]
pub struct AgentToolError {
    pub code: String,
    pub message: String,
    pub status: AgentToolStatus,
}

impl AgentToolError {
    pub fn denied(code: &str, message: &str) -> Self {
        Self { code: code.into(), message: message.into(), status: AgentToolStatus::Denied }
    }

    pub fn failed(code: &str, message: &str) -> Self {
        Self { code: code.into(), message: message.into(), status: AgentToolStatus::Failed }
    }

    pub fn invalid_request(message: &str) -> Self {
        Self { code: "invalid_request".into(), message: message.into(), status: AgentToolStatus::Failed }
    }

    pub fn to_diagnostic(&self) -> AgentDiagnostic {
        AgentDiagnostic {
            level: DiagnosticLevel::Error,
            code: self.code.clone(),
            message: self.message.clone(),
        }
    }
}

// ================================================================
// E1.1.4 — Capability mapping table
// ================================================================

/// All public tool names, sorted.
pub const ALL_TOOLS: &[&str] = &[
    "cmd.run",
    "fs.list",
    "fs.mkdir",
    "fs.read",
    "fs.remove",
    "fs.write",
    "git.add",
    "git.commit",
    "git.diff",
    "git.status",
    "http.fetch",
];

/// Get the internal capability for a public tool name.
pub fn capability_for_tool(tool: &str) -> Option<&'static str> {
    match tool {
        "fs.read"    => Some("filesystem.read"),
        "fs.write"   => Some("filesystem.write"),
        "fs.list"    => Some("filesystem.list"),
        "fs.mkdir"   => Some("filesystem.write"),
        "fs.remove"  => Some("filesystem.write"),
        "cmd.run"    => Some("command.exec"),
        "http.fetch" => Some("network.fetch"),
        "git.status" => Some("repository.sync"),
        "git.diff"   => Some("repository.sync"),
        "git.add"    => Some("repository.sync"),
        "git.commit" => Some("repository.sync"),
        _ => None,
    }
}

/// List all public tool names.
pub fn all_tools() -> &'static [&'static str] {
    ALL_TOOLS
}

// ================================================================
// E1.1.5 — Error mapping (CanonicalError → agent-visible)
// ================================================================

use crate::capability_semantics::CanonicalError;

/// Map internal CanonicalError to agent-visible error.
pub fn map_error(err: &CanonicalError) -> AgentToolError {
    match err {
        CanonicalError::DeniedPolicy { reason } =>
            AgentToolError::denied("denied.policy", reason),
        CanonicalError::DeniedFilesystem { reason, .. } =>
            AgentToolError::denied("denied.policy", reason),
        CanonicalError::DeniedNetwork { reason, .. } =>
            AgentToolError::denied("denied.policy", reason),
        CanonicalError::DeniedRepository { reason, .. } =>
            AgentToolError::denied("denied.capability", reason),
        CanonicalError::NotFoundPath { path } =>
            AgentToolError::failed("not_found", &format!("path not found: {}", path)),
        CanonicalError::NotFoundRepo { path } =>
            AgentToolError::failed("not_found", &format!("repository not found: {}", path)),
        CanonicalError::NotFoundRef { ref_name } =>
            AgentToolError::failed("not_found", &format!("ref not found: {}", ref_name)),
        CanonicalError::NotFoundRemote { url } =>
            AgentToolError::failed("not_found", &format!("remote not found: {}", url)),
        CanonicalError::ConflictState { detail } =>
            AgentToolError::failed("conflict", detail),
        CanonicalError::InvalidInput { field, reason } =>
            AgentToolError::failed("invalid_request", &format!("{}: {}", field, reason)),
        CanonicalError::Timeout { timeout_ms } =>
            AgentToolError::failed("timeout", &format!("timed out after {}ms", timeout_ms)),
        CanonicalError::Unreachable { endpoint } =>
            AgentToolError::failed("transport", &format!("unreachable: {}", endpoint)),
        CanonicalError::InternalError { detail } =>
            AgentToolError::failed("internal", detail),
    }
}

// ================================================================
// E1.1.6 — Response builder
// ================================================================

/// Build a success response.
pub fn success_response(
    request: &AgentToolRequest,
    output: serde_json::Value,
    trace_id: &str,
    chain_digest: &str,
) -> AgentToolResponse {
    AgentToolResponse {
        abi_version: ABI_VERSION.into(),
        request_id: request.request_id.clone(),
        tool: request.tool.clone(),
        status: AgentToolStatus::Success,
        output,
        diagnostics: Vec::new(),
        proof: AgentProofRef {
            trace_id: trace_id.into(),
            chain_digest: chain_digest.into(),
            proof_path: None,
        },
    }
}

/// Build a denied response.
pub fn denied_response(
    request: &AgentToolRequest,
    error: &AgentToolError,
    trace_id: &str,
    chain_digest: &str,
) -> AgentToolResponse {
    AgentToolResponse {
        abi_version: ABI_VERSION.into(),
        request_id: request.request_id.clone(),
        tool: request.tool.clone(),
        status: AgentToolStatus::Denied,
        output: serde_json::Value::Null,
        diagnostics: vec![error.to_diagnostic()],
        proof: AgentProofRef {
            trace_id: trace_id.into(),
            chain_digest: chain_digest.into(),
            proof_path: None,
        },
    }
}

/// Build a failure response.
pub fn failure_response(
    request: &AgentToolRequest,
    error: &AgentToolError,
    trace_id: &str,
    chain_digest: &str,
) -> AgentToolResponse {
    AgentToolResponse {
        abi_version: ABI_VERSION.into(),
        request_id: request.request_id.clone(),
        tool: request.tool.clone(),
        status: AgentToolStatus::Failed,
        output: serde_json::Value::Null,
        diagnostics: vec![error.to_diagnostic()],
        proof: AgentProofRef {
            trace_id: trace_id.into(),
            chain_digest: chain_digest.into(),
            proof_path: None,
        },
    }
}

/// Build a pre-substrate rejection (no proof artifact).
pub fn rejection_response(
    request: &AgentToolRequest,
    error: &AgentToolError,
) -> AgentToolResponse {
    AgentToolResponse {
        abi_version: ABI_VERSION.into(),
        request_id: request.request_id.clone(),
        tool: request.tool.clone(),
        status: error.status,
        output: serde_json::Value::Null,
        diagnostics: vec![error.to_diagnostic()],
        proof: AgentProofRef {
            trace_id: String::new(),
            chain_digest: String::new(),
            proof_path: None,
        },
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_request(tool: &str) -> AgentToolRequest {
        AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: tool.into(),
            arguments: serde_json::json!({"path": "/workspace/file.txt"}),
            request_id: "req-001".into(),
        }
    }

    // ---- E1.1.1: Request validation ----

    #[test]
    fn valid_request_accepted() {
        let req = valid_request("fs.read");
        assert!(req.validate().is_ok());
    }

    #[test]
    fn missing_abi_version_rejected() {
        let req = AgentToolRequest {
            abi_version: "wrong/v99".into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "r".into(),
        };
        assert!(req.validate().is_err());
    }

    #[test]
    fn missing_tool_rejected() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: String::new(),
            arguments: serde_json::json!({}),
            request_id: "r".into(),
        };
        assert!(req.validate().is_err());
    }

    #[test]
    fn unknown_tool_rejected() {
        let req = valid_request("evil.hack");
        assert!(req.validate().is_err());
    }

    #[test]
    fn missing_request_id_rejected() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: String::new(),
        };
        assert!(req.validate().is_err());
    }

    // ---- E1.1.2: Response structure ----

    #[test]
    fn success_response_stable() {
        let req = valid_request("fs.read");
        let resp = success_response(&req, serde_json::json!({"content": "hello"}), "trace-1", "digest-1");
        assert_eq!(resp.status, AgentToolStatus::Success);
        assert_eq!(resp.request_id, "req-001");
        assert_eq!(resp.tool, "fs.read");
        assert_eq!(resp.abi_version, ABI_VERSION);
        assert!(resp.diagnostics.is_empty());
        assert!(!resp.proof.trace_id.is_empty());
    }

    #[test]
    fn denied_response_stable() {
        let req = valid_request("fs.read");
        let err = AgentToolError::denied("denied.policy", ".env denied");
        let resp = denied_response(&req, &err, "trace-2", "digest-2");
        assert_eq!(resp.status, AgentToolStatus::Denied);
        assert_eq!(resp.diagnostics.len(), 1);
        assert_eq!(resp.diagnostics[0].code, "denied.policy");
    }

    #[test]
    fn failure_response_stable() {
        let req = valid_request("fs.read");
        let err = AgentToolError::failed("not_found", "file missing");
        let resp = failure_response(&req, &err, "trace-3", "digest-3");
        assert_eq!(resp.status, AgentToolStatus::Failed);
        assert_eq!(resp.diagnostics[0].code, "not_found");
    }

    #[test]
    fn rejection_has_empty_proof() {
        let req = valid_request("evil.hack");
        let err = AgentToolError::invalid_request("unknown tool");
        let resp = rejection_response(&req, &err);
        assert!(resp.proof.trace_id.is_empty());
        assert!(resp.proof.chain_digest.is_empty());
    }

    #[test]
    fn request_id_echoed_exactly() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "unique-id-12345".into(),
        };
        let resp = success_response(&req, serde_json::json!({}), "t", "d");
        assert_eq!(resp.request_id, "unique-id-12345");
    }

    // ---- E1.1.4: Capability mapping ----

    #[test]
    fn all_tools_have_capability_mapping() {
        for tool in all_tools() {
            assert!(capability_for_tool(tool).is_some(),
                "tool '{}' has no capability mapping", tool);
        }
    }

    #[test]
    fn capability_mapping_correct() {
        assert_eq!(capability_for_tool("fs.read"), Some("filesystem.read"));
        assert_eq!(capability_for_tool("fs.write"), Some("filesystem.write"));
        assert_eq!(capability_for_tool("fs.list"), Some("filesystem.list"));
        assert_eq!(capability_for_tool("fs.mkdir"), Some("filesystem.write"));
        assert_eq!(capability_for_tool("fs.remove"), Some("filesystem.write"));
        assert_eq!(capability_for_tool("cmd.run"), Some("command.exec"));
        assert_eq!(capability_for_tool("http.fetch"), Some("network.fetch"));
        assert_eq!(capability_for_tool("git.status"), Some("repository.sync"));
        assert_eq!(capability_for_tool("git.diff"), Some("repository.sync"));
        assert_eq!(capability_for_tool("git.add"), Some("repository.sync"));
        assert_eq!(capability_for_tool("git.commit"), Some("repository.sync"));
    }

    #[test]
    fn unknown_tool_has_no_mapping() {
        assert!(capability_for_tool("evil.hack").is_none());
        assert!(capability_for_tool("").is_none());
    }

    #[test]
    fn exactly_eleven_public_tools() {
        assert_eq!(all_tools().len(), 11);
    }

    // ---- E1.1.5: Error mapping ----

    #[test]
    fn canonical_errors_map_to_agent_errors() {
        let denied = map_error(&CanonicalError::DeniedPolicy { reason: "test".into() });
        assert_eq!(denied.status, AgentToolStatus::Denied);
        assert_eq!(denied.code, "denied.policy");

        let not_found = map_error(&CanonicalError::NotFoundPath { path: "/x".into() });
        assert_eq!(not_found.status, AgentToolStatus::Failed);
        assert_eq!(not_found.code, "not_found");

        let timeout = map_error(&CanonicalError::Timeout { timeout_ms: 30000 });
        assert_eq!(timeout.code, "timeout");

        let transport = map_error(&CanonicalError::Unreachable { endpoint: "x".into() });
        assert_eq!(transport.code, "transport");
    }

    // ---- E1.1.6: Proof boundary ----

    #[test]
    fn response_contains_proof_ref_not_trace() {
        let req = valid_request("fs.read");
        let resp = success_response(&req, serde_json::json!({}), "trace-id", "chain-digest");
        // Proof ref present
        assert_eq!(resp.proof.trace_id, "trace-id");
        assert_eq!(resp.proof.chain_digest, "chain-digest");
        // No ExecutionTrace inline — only ref
        let json = serde_json::to_string(&resp).unwrap();
        assert!(!json.contains("steps"));
        assert!(!json.contains("adapter"));
    }

    // ---- JSON stability ----

    #[test]
    fn response_json_roundtrip() {
        let req = valid_request("fs.read");
        let resp = success_response(&req, serde_json::json!({"content": "hello"}), "t1", "d1");
        let json = serde_json::to_string_pretty(&resp).unwrap();
        let parsed: AgentToolResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.request_id, "req-001");
        assert_eq!(parsed.tool, "fs.read");
        assert_eq!(parsed.status, AgentToolStatus::Success);
        assert_eq!(parsed.proof.trace_id, "t1");
    }

    #[test]
    fn request_json_roundtrip() {
        let req = valid_request("cmd.run");
        let json = serde_json::to_string(&req).unwrap();
        let parsed: AgentToolRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.tool, "cmd.run");
        assert_eq!(parsed.abi_version, ABI_VERSION);
    }

    // ---- No adapter leakage ----

    #[test]
    fn no_adapter_in_response() {
        let req = valid_request("fs.read");
        let resp = success_response(&req, serde_json::json!({"content": "x"}), "t", "d");
        let json = serde_json::to_string(&resp).unwrap();
        assert!(!json.contains("wasi-filesystem"));
        assert!(!json.contains("command-service"));
        assert!(!json.contains("git-component"));
        assert!(!json.contains("curl-component"));
        assert!(!json.contains("wasi-http"));
    }

    // ---- G7: Golden JSON fixtures ----

    #[test]
    fn golden_success_response() {
        let req = valid_request("fs.read");
        let resp = success_response(
            &req,
            serde_json::json!({"content": "hello"}),
            "trace-golden",
            "digest-golden",
        );
        let json = serde_json::to_string(&resp).unwrap();
        // Frozen field order: abi_version, request_id, tool, status, output, diagnostics, proof
        assert_eq!(
            json,
            r#"{"abi_version":"agent-tool-abi/v1","request_id":"req-001","tool":"fs.read","status":"success","output":{"content":"hello"},"diagnostics":[],"proof":{"trace_id":"trace-golden","chain_digest":"digest-golden"}}"#
        );
    }

    #[test]
    fn golden_denied_response() {
        let req = valid_request("fs.read");
        let err = AgentToolError::denied("denied.policy", ".env blocked");
        let resp = denied_response(&req, &err, "trace-d", "digest-d");
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            json,
            r#"{"abi_version":"agent-tool-abi/v1","request_id":"req-001","tool":"fs.read","status":"denied","output":null,"diagnostics":[{"level":"error","code":"denied.policy","message":".env blocked"}],"proof":{"trace_id":"trace-d","chain_digest":"digest-d"}}"#
        );
    }

    #[test]
    fn golden_request() {
        let req = valid_request("fs.read");
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            json,
            r#"{"abi_version":"agent-tool-abi/v1","tool":"fs.read","arguments":{"path":"/workspace/file.txt"},"request_id":"req-001"}"#
        );
    }

    #[test]
    fn golden_rejection_response() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "evil.hack".into(),
            arguments: serde_json::json!({}),
            request_id: "req-bad".into(),
        };
        let err = AgentToolError::invalid_request("unknown tool: evil.hack");
        let resp = rejection_response(&req, &err);
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            json,
            r#"{"abi_version":"agent-tool-abi/v1","request_id":"req-bad","tool":"evil.hack","status":"failed","output":null,"diagnostics":[{"level":"error","code":"invalid_request","message":"unknown tool: evil.hack"}],"proof":{"trace_id":"","chain_digest":""}}"#
        );
    }
}
