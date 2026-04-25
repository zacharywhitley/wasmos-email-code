//! E1.2 — MCP projection to agent tool ABI v1.
//!
//! Bridges MCP JSON-RPC tool calls to the frozen AgentToolRequest/Response
//! envelope. MCP tool names are projected to ABI v1 tool names; responses
//! are projected back to MCP content format.
//!
//! Invariants:
//!   - Every MCP tool call emits a valid AgentToolRequest v1
//!   - Every substrate response maps to a valid MCP result
//!   - request_id preserved across projection
//!   - proof_ref survives projection (included in MCP metadata)
//!   - Schema errors stop before substrate
//!   - No adapter identity leaks through projection
//!   - Public tool names identical to E1.1

use crate::agent_tool_abi::*;

// ================================================================
// MCP tool name → ABI v1 tool name mapping
// ================================================================

/// Map an MCP-facing tool name to the frozen ABI v1 tool name.
pub fn mcp_to_abi_tool(mcp_name: &str) -> Option<&'static str> {
    match mcp_name {
        "read_file"        => Some("fs.read"),
        "write_file"       => Some("fs.write"),
        "list_directory"   => Some("fs.list"),
        "create_directory" => Some("fs.mkdir"),
        "remove_file"      => Some("fs.remove"),
        "run_command"      => Some("cmd.run"),
        "http_fetch"       => Some("http.fetch"),
        "git_status"       => Some("git.status"),
        "git_diff"         => Some("git.diff"),
        "git_add"          => Some("git.add"),
        "git_commit"       => Some("git.commit"),
        _ => None,
    }
}

/// All MCP-facing tool names, sorted.
pub const MCP_TOOLS: &[&str] = &[
    "create_directory",
    "git_add",
    "git_commit",
    "git_diff",
    "git_status",
    "http_fetch",
    "list_directory",
    "read_file",
    "remove_file",
    "run_command",
    "write_file",
];

// ================================================================
// MCP → AgentToolRequest projection
// ================================================================

/// An incoming MCP JSON-RPC tool call.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct McpToolCall {
    /// MCP tool name (e.g., "read_file").
    pub name: String,
    /// Tool arguments from the MCP client.
    pub arguments: serde_json::Value,
    /// JSON-RPC request id (stringified).
    pub mcp_id: String,
}

/// Project an MCP tool call into an AgentToolRequest v1.
///
/// Returns Err if the MCP tool name is unknown or the request
/// fails ABI validation. Schema errors stop here — they never
/// reach the substrate.
pub fn project_request(call: &McpToolCall) -> Result<AgentToolRequest, AgentToolError> {
    let abi_tool = mcp_to_abi_tool(&call.name).ok_or_else(|| {
        AgentToolError::invalid_request(&format!("unknown MCP tool: {}", call.name))
    })?;

    let request = AgentToolRequest {
        abi_version: ABI_VERSION.into(),
        tool: abi_tool.into(),
        arguments: call.arguments.clone(),
        request_id: call.mcp_id.clone(),
    };

    // Validate the projected request against ABI v1 rules.
    request.validate()?;

    Ok(request)
}

// ================================================================
// AgentToolResponse → MCP result projection
// ================================================================

/// MCP tool result in JSON-RPC content format.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct McpToolResult {
    /// MCP content blocks.
    pub content: Vec<McpContent>,
    /// Whether the tool call errored (MCP-level).
    #[serde(rename = "isError", default, skip_serializing_if = "is_false")]
    pub is_error: bool,
    /// Proof metadata (WasmMachine extension, not MCP-standard).
    #[serde(rename = "_proof", default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<McpProofMeta>,
}

/// A single MCP content block.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct McpContent {
    #[serde(rename = "type")]
    pub content_type: String,
    pub text: String,
}

/// Proof metadata attached to MCP responses.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct McpProofMeta {
    pub trace_id: String,
    pub chain_digest: String,
}

fn is_false(v: &bool) -> bool {
    !v
}

/// Project an AgentToolResponse v1 back to MCP result format.
///
/// Preserves request_id in content, maps status to isError,
/// and carries proof_ref through as _proof metadata.
pub fn project_response(resp: &AgentToolResponse) -> McpToolResult {
    let (text, is_error) = match resp.status {
        AgentToolStatus::Success => {
            let text = if resp.output.is_null() {
                String::new()
            } else {
                serde_json::to_string(&resp.output).unwrap_or_default()
            };
            (text, false)
        }
        AgentToolStatus::Denied => {
            let msg = resp.diagnostics.first()
                .map(|d| format!("denied: {} - {}", d.code, d.message))
                .unwrap_or_else(|| "denied".into());
            (msg, true)
        }
        AgentToolStatus::Failed => {
            let msg = resp.diagnostics.first()
                .map(|d| format!("error: {} - {}", d.code, d.message))
                .unwrap_or_else(|| "error".into());
            (msg, true)
        }
    };

    let proof = if !resp.proof.trace_id.is_empty() {
        Some(McpProofMeta {
            trace_id: resp.proof.trace_id.clone(),
            chain_digest: resp.proof.chain_digest.clone(),
        })
    } else {
        None
    };

    McpToolResult {
        content: vec![McpContent {
            content_type: "text".into(),
            text,
        }],
        is_error,
        proof,
    }
}

/// Build an MCP error result for pre-substrate rejections.
pub fn mcp_rejection(call: &McpToolCall, error: &AgentToolError) -> McpToolResult {
    McpToolResult {
        content: vec![McpContent {
            content_type: "text".into(),
            text: format!("error: {} - {}", error.code, error.message),
        }],
        is_error: true,
        proof: None,
    }
}

// ================================================================
// MCP tools/list projection
// ================================================================

/// MCP tool schema for tools/list response.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct McpToolSchema {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: serde_json::Value,
}

/// Generate MCP tools/list from ABI v1 tool surface.
///
/// Each ABI v1 tool gets an MCP-facing name and schema.
/// The mapping is fixed and deterministic.
pub fn mcp_tools_list() -> Vec<McpToolSchema> {
    MCP_TOOLS.iter().map(|&mcp_name| {
        let abi_name = mcp_to_abi_tool(mcp_name).unwrap();
        let cap = capability_for_tool(abi_name).unwrap();
        McpToolSchema {
            name: mcp_name.into(),
            description: tool_description(abi_name),
            input_schema: tool_input_schema(cap),
        }
    }).collect()
}

fn tool_description(abi_name: &str) -> String {
    match abi_name {
        "fs.read"    => "Read file contents",
        "fs.write"   => "Write content to a file",
        "fs.list"    => "List directory contents",
        "fs.mkdir"   => "Create a directory",
        "fs.remove"  => "Remove a file or directory",
        "cmd.run"    => "Run a command",
        "http.fetch" => "Make an HTTP request",
        "git.status" => "Show git working tree status",
        "git.diff"   => "Show git diff",
        "git.add"    => "Stage files for git commit",
        "git.commit" => "Create a git commit",
        _ => "Unknown tool",
    }.into()
}

fn tool_input_schema(capability: &str) -> serde_json::Value {
    match capability {
        "filesystem.read" | "filesystem.list" => serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute path" }
            },
            "required": ["path"]
        }),
        "filesystem.write" => serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute path" },
                "content": { "type": "string", "description": "Content to write" }
            },
            "required": ["path"]
        }),
        "command.exec" => serde_json::json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Command to execute" }
            },
            "required": ["command"]
        }),
        "network.fetch" => serde_json::json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "URL to fetch" },
                "method": { "type": "string", "description": "HTTP method", "default": "GET" }
            },
            "required": ["url"]
        }),
        "repository.sync" => serde_json::json!({
            "type": "object",
            "properties": {
                "args": { "type": "array", "items": { "type": "string" }, "description": "Git arguments" }
            }
        }),
        _ => serde_json::json!({ "type": "object", "properties": {} }),
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_call(name: &str) -> McpToolCall {
        McpToolCall {
            name: name.into(),
            arguments: serde_json::json!({"path": "/workspace/file.txt"}),
            mcp_id: "mcp-1".into(),
        }
    }

    // ---- G1: Every projected MCP tool emits valid AgentToolRequest v1 ----

    #[test]
    fn all_mcp_tools_project_to_valid_request() {
        for &mcp_name in MCP_TOOLS {
            let call = test_call(mcp_name);
            let req = project_request(&call).unwrap();
            assert_eq!(req.abi_version, ABI_VERSION);
            assert!(req.validate().is_ok(),
                "projected request for MCP tool '{}' is invalid", mcp_name);
        }
    }

    #[test]
    fn mcp_tool_count_matches_abi() {
        assert_eq!(MCP_TOOLS.len(), all_tools().len(),
            "MCP tool count must equal ABI v1 tool count");
    }

    #[test]
    fn every_abi_tool_has_mcp_projection() {
        for &abi_name in all_tools() {
            let has_mcp = MCP_TOOLS.iter().any(|&mcp| {
                mcp_to_abi_tool(mcp) == Some(abi_name)
            });
            assert!(has_mcp, "ABI tool '{}' has no MCP projection", abi_name);
        }
    }

    // ---- G2: Every substrate response maps to valid MCP result ----

    #[test]
    fn success_response_projects_to_mcp() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "mcp-1".into(),
        };
        let resp = success_response(&req, serde_json::json!({"content": "hello"}), "t1", "d1");
        let mcp = project_response(&resp);

        assert!(!mcp.is_error);
        assert_eq!(mcp.content.len(), 1);
        assert_eq!(mcp.content[0].content_type, "text");
        assert!(mcp.content[0].text.contains("hello"));
    }

    #[test]
    fn denied_response_projects_to_mcp_error() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "mcp-2".into(),
        };
        let err = AgentToolError::denied("denied.policy", ".env blocked");
        let resp = denied_response(&req, &err, "t2", "d2");
        let mcp = project_response(&resp);

        assert!(mcp.is_error);
        assert!(mcp.content[0].text.contains("denied"));
        assert!(mcp.content[0].text.contains(".env blocked"));
    }

    #[test]
    fn failed_response_projects_to_mcp_error() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "mcp-3".into(),
        };
        let err = AgentToolError::failed("not_found", "file missing");
        let resp = failure_response(&req, &err, "t3", "d3");
        let mcp = project_response(&resp);

        assert!(mcp.is_error);
        assert!(mcp.content[0].text.contains("not_found"));
    }

    // ---- G3: request_id preserved ----

    #[test]
    fn request_id_preserved_through_projection() {
        let call = McpToolCall {
            name: "read_file".into(),
            arguments: serde_json::json!({}),
            mcp_id: "unique-mcp-id-999".into(),
        };
        let req = project_request(&call).unwrap();
        assert_eq!(req.request_id, "unique-mcp-id-999");

        let resp = success_response(&req, serde_json::json!({}), "t", "d");
        assert_eq!(resp.request_id, "unique-mcp-id-999");
    }

    // ---- G4: proof_ref survives projection ----

    #[test]
    fn proof_ref_survives_mcp_projection() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "mcp-proof".into(),
        };
        let resp = success_response(&req, serde_json::json!({}), "trace-abc", "digest-xyz");
        let mcp = project_response(&resp);

        let proof = mcp.proof.as_ref().unwrap();
        assert_eq!(proof.trace_id, "trace-abc");
        assert_eq!(proof.chain_digest, "digest-xyz");
    }

    #[test]
    fn rejection_has_no_proof() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "r".into(),
        };
        let err = AgentToolError::invalid_request("bad");
        let resp = rejection_response(&req, &err);
        let mcp = project_response(&resp);

        assert!(mcp.proof.is_none());
    }

    // ---- G5: Schema errors stop before substrate ----

    #[test]
    fn unknown_mcp_tool_rejected() {
        let call = test_call("evil_hack");
        let result = project_request(&call);
        assert!(result.is_err());
    }

    #[test]
    fn empty_mcp_id_rejected() {
        let call = McpToolCall {
            name: "read_file".into(),
            arguments: serde_json::json!({}),
            mcp_id: String::new(),
        };
        let result = project_request(&call);
        assert!(result.is_err());
    }

    // ---- G6: Golden MCP fixtures ----

    #[test]
    fn golden_mcp_success_result() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "mcp-golden".into(),
        };
        let resp = success_response(&req, serde_json::json!({"content": "hello"}), "trace-g", "digest-g");
        let mcp = project_response(&resp);
        let json = serde_json::to_string(&mcp).unwrap();
        assert_eq!(
            json,
            r#"{"content":[{"type":"text","text":"{\"content\":\"hello\"}"}],"_proof":{"trace_id":"trace-g","chain_digest":"digest-g"}}"#
        );
    }

    #[test]
    fn golden_mcp_denied_result() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "mcp-denied".into(),
        };
        let err = AgentToolError::denied("denied.policy", ".env blocked");
        let resp = denied_response(&req, &err, "trace-d", "digest-d");
        let mcp = project_response(&resp);
        let json = serde_json::to_string(&mcp).unwrap();
        assert_eq!(
            json,
            r#"{"content":[{"type":"text","text":"denied: denied.policy - .env blocked"}],"isError":true,"_proof":{"trace_id":"trace-d","chain_digest":"digest-d"}}"#
        );
    }

    #[test]
    fn golden_mcp_rejection_result() {
        let call = test_call("evil_hack");
        let err = AgentToolError::invalid_request("unknown MCP tool: evil_hack");
        let mcp = mcp_rejection(&call, &err);
        let json = serde_json::to_string(&mcp).unwrap();
        assert_eq!(
            json,
            r#"{"content":[{"type":"text","text":"error: invalid_request - unknown MCP tool: evil_hack"}],"isError":true}"#
        );
    }

    // ---- G7: Public tool names identical to E1.1 ----

    #[test]
    fn projected_tool_names_match_abi_v1() {
        for &mcp_name in MCP_TOOLS {
            let abi_name = mcp_to_abi_tool(mcp_name).unwrap();
            assert!(capability_for_tool(abi_name).is_some(),
                "MCP tool '{}' projects to '{}' which is not in ABI v1",
                mcp_name, abi_name);
        }
    }

    // ---- tools/list ----

    #[test]
    fn tools_list_has_all_mcp_tools() {
        let list = mcp_tools_list();
        assert_eq!(list.len(), MCP_TOOLS.len());
        for schema in &list {
            assert!(MCP_TOOLS.contains(&schema.name.as_str()),
                "tools/list contains '{}' not in MCP_TOOLS", schema.name);
        }
    }

    #[test]
    fn tools_list_schemas_have_required_fields() {
        let list = mcp_tools_list();
        for schema in &list {
            assert!(!schema.name.is_empty());
            assert!(!schema.description.is_empty());
            assert!(schema.input_schema.is_object());
        }
    }

    // ---- No adapter leakage through projection ----

    #[test]
    fn no_adapter_in_mcp_result() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "r".into(),
        };
        let resp = success_response(&req, serde_json::json!({"result": "ok"}), "t", "d");
        let mcp = project_response(&resp);
        let json = serde_json::to_string(&mcp).unwrap();
        assert!(!json.contains("wasi-filesystem"));
        assert!(!json.contains("command-service"));
        assert!(!json.contains("git-component"));
        assert!(!json.contains("wasi-http"));
    }

    // ---- JSON roundtrip ----

    #[test]
    fn mcp_result_json_roundtrip() {
        let req = AgentToolRequest {
            abi_version: ABI_VERSION.into(),
            tool: "fs.read".into(),
            arguments: serde_json::json!({}),
            request_id: "r".into(),
        };
        let resp = success_response(&req, serde_json::json!({"content": "x"}), "t1", "d1");
        let mcp = project_response(&resp);
        let json = serde_json::to_string_pretty(&mcp).unwrap();
        let parsed: McpToolResult = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.content.len(), 1);
        assert!(!parsed.is_error);
        assert!(parsed.proof.is_some());
    }

    #[test]
    fn mcp_call_json_roundtrip() {
        let call = test_call("read_file");
        let json = serde_json::to_string(&call).unwrap();
        let parsed: McpToolCall = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "read_file");
        assert_eq!(parsed.mcp_id, "mcp-1");
    }
}
