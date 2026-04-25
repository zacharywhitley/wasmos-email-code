//! T2.0 — Tool invocation: PATH resolution, capability admission, proof.
//!
//! Runtime pipeline:
//!   command.exec("jq", args)
//!     → PATH resolution: /bin/jq
//!     → tool manifest lookup
//!     → capability admission (runtime policy)
//!     → wasm component execution (simulated in tests)
//!     → stdout/stderr/exit-code envelope
//!     → audit/proof record
//!
//! Claude sees normal command behavior.
//! WasmMachine sees governed capability execution.

use std::collections::BTreeMap;
use super::manifest::*;
use super::store::ToolStore;

// ================================================================
// Invocation request
// ================================================================

/// A command.exec request from the agent.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InvokeRequest {
    /// Command name (e.g., "jq").
    pub command: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Working directory.
    #[serde(default)]
    pub cwd: String,
    /// Environment variables.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Standard input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    /// Caller request ID.
    pub request_id: String,
}

// ================================================================
// Runtime policy
// ================================================================

/// Runtime capability policy for a specific invocation.
///
/// Separate from install-time policy. Installing curl does not
/// imply unlimited network access.
#[derive(Debug, Clone)]
pub struct RuntimePolicy {
    /// Filesystem paths the tool may read.
    pub readable_paths: Vec<String>,
    /// Filesystem paths the tool may write.
    pub writable_paths: Vec<String>,
    /// Whether network access is allowed for this invocation.
    pub network_allowed: bool,
    /// Whether the tool may spawn sub-commands.
    pub exec_allowed: bool,
    /// Maximum execution time in milliseconds.
    pub timeout_ms: u64,
}

impl RuntimePolicy {
    /// Default sandbox: read workspace, write workspace, no network, no exec.
    pub fn sandbox(workspace: &str) -> Self {
        Self {
            readable_paths: vec![workspace.into()],
            writable_paths: vec![workspace.into()],
            network_allowed: false,
            exec_allowed: false,
            timeout_ms: 30_000,
        }
    }
}

// ================================================================
// Invocation result
// ================================================================

/// Result of a tool invocation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InvokeResult {
    pub success: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub tool_name: String,
    pub request_id: String,
    pub proof: InvokeProof,
}

/// Proof artifact for a tool invocation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InvokeProof {
    pub operation: String,
    pub command: String,
    pub tool_name: String,
    pub tool_version: String,
    pub tool_digest: String,
    pub args: Vec<String>,
    pub exit_code: i32,
    pub capabilities_used: Vec<String>,
    pub invoke_digest: String,
}

// ================================================================
// Invocation error
// ================================================================

/// Why an invocation was rejected before execution.
#[derive(Debug, Clone)]
pub enum InvokeError {
    /// Command not found in PATH.
    NotFound { command: String },
    /// Capability denied by runtime policy.
    CapabilityDenied { capability: String, reason: String },
    /// Execution failed.
    ExecutionFailed { detail: String },
}

impl InvokeError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound { .. } => "not_found",
            Self::CapabilityDenied { .. } => "denied",
            Self::ExecutionFailed { .. } => "failed",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NotFound { command } => format!("command not found: {}", command),
            Self::CapabilityDenied { capability, reason } =>
                format!("{}: {}", capability, reason),
            Self::ExecutionFailed { detail } => detail.clone(),
        }
    }
}

// ================================================================
// Invocation pipeline
// ================================================================

/// Execute a tool invocation through the governed pipeline.
///
/// Steps:
///   1. Resolve command via PATH
///   2. Look up tool manifest
///   3. Check declared capabilities against runtime policy
///   4. Execute (via provided executor function)
///   5. Emit invocation proof
pub fn invoke_tool<F>(
    store: &ToolStore,
    request: &InvokeRequest,
    policy: &RuntimePolicy,
    executor: F,
) -> Result<InvokeResult, InvokeError>
where
    F: FnOnce(&ToolManifest, &InvokeRequest) -> (i32, String, String),
{
    // Step 1+2: Resolve command → manifest
    let manifest = store.resolve_command(&request.command)
        .ok_or_else(|| InvokeError::NotFound {
            command: request.command.clone(),
        })?;

    // Step 3: Runtime capability admission
    admit_capabilities(manifest, request, policy)?;

    // Step 4: Execute
    let (exit_code, stdout, stderr) = executor(manifest, request);

    // Step 5: Proof
    let capabilities_used = infer_capabilities_used(manifest, request);
    let proof = InvokeProof {
        operation: "invoke".into(),
        command: request.command.clone(),
        tool_name: manifest.name.clone(),
        tool_version: manifest.version.clone(),
        tool_digest: manifest.digest.clone(),
        args: request.args.clone(),
        exit_code,
        capabilities_used: capabilities_used.clone(),
        invoke_digest: invoke_digest(manifest, request),
    };

    Ok(InvokeResult {
        success: exit_code == 0,
        exit_code,
        stdout,
        stderr,
        tool_name: manifest.name.clone(),
        request_id: request.request_id.clone(),
        proof,
    })
}

/// Check declared capabilities against runtime policy.
fn admit_capabilities(
    manifest: &ToolManifest,
    request: &InvokeRequest,
    policy: &RuntimePolicy,
) -> Result<(), InvokeError> {
    // Check filesystem.read
    if manifest.capabilities.filesystem_read {
        // Check that requested paths are within readable_paths
        for arg in &request.args {
            if arg.starts_with('/') && !policy.readable_paths.iter().any(|p| arg.starts_with(p)) {
                return Err(InvokeError::CapabilityDenied {
                    capability: "filesystem.read".into(),
                    reason: format!("path '{}' not in readable paths", arg),
                });
            }
        }
    }

    // Check network.fetch
    if manifest.capabilities.network_fetch && !policy.network_allowed {
        return Err(InvokeError::CapabilityDenied {
            capability: "network.fetch".into(),
            reason: "network access denied by runtime policy".into(),
        });
    }

    // Check command.exec
    if manifest.capabilities.command_exec && !policy.exec_allowed {
        return Err(InvokeError::CapabilityDenied {
            capability: "command.exec".into(),
            reason: "subprocess execution denied by runtime policy".into(),
        });
    }

    Ok(())
}

/// Infer which capabilities were actually used.
fn infer_capabilities_used(manifest: &ToolManifest, request: &InvokeRequest) -> Vec<String> {
    let mut used = Vec::new();
    if manifest.capabilities.filesystem_read {
        // If any arg looks like a path, filesystem.read was used
        if request.args.iter().any(|a| a.contains('/') || a.contains('.')) {
            used.push("filesystem.read".into());
        }
    }
    if manifest.capabilities.stdout_write {
        used.push("stdout.write".into());
    }
    if manifest.capabilities.stderr_write {
        used.push("stderr.write".into());
    }
    used
}

fn invoke_digest(manifest: &ToolManifest, request: &InvokeRequest) -> String {
    let content = format!("{}:{}:{}", manifest.digest, request.command, request.args.join(" "));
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
    use super::super::manifest::*;
    use super::super::install::*;

    fn setup_jq_store() -> ToolStore {
        let mut store = ToolStore::new();
        let manifest = jq_manifest();
        let policy = InstallPolicy::default_policy();
        install_tool(&mut store, &manifest, 134_000, &policy);
        store
    }

    fn jq_request(filter: &str, file: &str) -> InvokeRequest {
        InvokeRequest {
            command: "jq".into(),
            args: vec![filter.into(), file.into()],
            cwd: "/workspace".into(),
            env: BTreeMap::new(),
            stdin: None,
            request_id: "req-jq-001".into(),
        }
    }

    // ---- G4: installed tool appears in PATH projection ----

    #[test]
    fn installed_tool_resolvable() {
        let store = setup_jq_store();
        assert!(store.resolve_command("jq").is_some());
        assert!(store.resolve_command("/bin/jq").is_some());
    }

    // ---- G5: command.exec can invoke installed tool ----

    #[test]
    fn invoke_jq_succeeds() {
        let store = setup_jq_store();
        let request = jq_request(".name", "/workspace/package.json");
        let policy = RuntimePolicy::sandbox("/workspace");

        let result = invoke_tool(&store, &request, &policy, |_manifest, _req| {
            (0, "\"WasmMachine\"".into(), String::new())
        }).unwrap();

        assert!(result.success);
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "\"WasmMachine\"");
        assert_eq!(result.tool_name, "jq");
        assert_eq!(result.request_id, "req-jq-001");
    }

    #[test]
    fn invoke_nonexistent_command_fails() {
        let store = setup_jq_store();
        let request = InvokeRequest {
            command: "evil".into(),
            args: Vec::new(),
            cwd: "/workspace".into(),
            env: BTreeMap::new(),
            stdin: None,
            request_id: "req-bad".into(),
        };
        let policy = RuntimePolicy::sandbox("/workspace");

        let err = invoke_tool(&store, &request, &policy, |_, _| {
            panic!("should not execute");
        }).unwrap_err();

        assert_eq!(err.code(), "not_found");
    }

    // ---- G6: declared capabilities are enforced ----

    #[test]
    fn filesystem_read_outside_workspace_denied() {
        let store = setup_jq_store();
        let request = jq_request(".name", "/etc/passwd");
        let policy = RuntimePolicy::sandbox("/workspace");

        let err = invoke_tool(&store, &request, &policy, |_, _| {
            panic!("should not execute");
        }).unwrap_err();

        assert_eq!(err.code(), "denied");
        assert!(err.message().contains("filesystem.read"));
    }

    #[test]
    fn network_denied_for_sandboxed_tool() {
        let mut store = ToolStore::new();
        let mut manifest = jq_manifest();
        manifest.name = "curl".into();
        manifest.capabilities.network_fetch = true;
        manifest.entrypoint.command = "curl".into();
        manifest.projection.path = "/bin/curl".into();
        manifest.digest = "sha256:cccc1111dddd2222eeee3333ffff4444aaaa5555bbbb6666cccc7777dddd8888".into();
        let ipolicy = InstallPolicy::permissive();
        install_tool(&mut store, &manifest, 200_000, &ipolicy);

        let request = InvokeRequest {
            command: "curl".into(),
            args: vec!["https://evil.com".into()],
            cwd: "/workspace".into(),
            env: BTreeMap::new(),
            stdin: None,
            request_id: "req-curl".into(),
        };
        let rpolicy = RuntimePolicy::sandbox("/workspace"); // no network

        let err = invoke_tool(&store, &request, &rpolicy, |_, _| {
            panic!("should not execute");
        }).unwrap_err();

        assert_eq!(err.code(), "denied");
        assert!(err.message().contains("network"));
    }

    #[test]
    fn workspace_path_allowed() {
        let store = setup_jq_store();
        let request = jq_request(".", "/workspace/data.json");
        let policy = RuntimePolicy::sandbox("/workspace");

        let result = invoke_tool(&store, &request, &policy, |_, _| {
            (0, "{}".into(), String::new())
        }).unwrap();

        assert!(result.success);
    }

    // ---- G8: runtime invocation emits proof ----

    #[test]
    fn invocation_emits_proof() {
        let store = setup_jq_store();
        let request = jq_request(".version", "/workspace/package.json");
        let policy = RuntimePolicy::sandbox("/workspace");

        let result = invoke_tool(&store, &request, &policy, |_, _| {
            (0, "\"1.0\"".into(), String::new())
        }).unwrap();

        assert_eq!(result.proof.operation, "invoke");
        assert_eq!(result.proof.command, "jq");
        assert_eq!(result.proof.tool_name, "jq");
        assert_eq!(result.proof.tool_version, "1.7.1");
        assert!(!result.proof.tool_digest.is_empty());
        assert_eq!(result.proof.exit_code, 0);
        assert!(!result.proof.invoke_digest.is_empty());
    }

    #[test]
    fn proof_captures_args() {
        let store = setup_jq_store();
        let request = jq_request(".items[]", "/workspace/data.json");
        let policy = RuntimePolicy::sandbox("/workspace");

        let result = invoke_tool(&store, &request, &policy, |_, _| {
            (0, "item1\nitem2".into(), String::new())
        }).unwrap();

        assert_eq!(result.proof.args, vec![".items[]", "/workspace/data.json"]);
    }

    #[test]
    fn proof_records_nonzero_exit() {
        let store = setup_jq_store();
        let request = jq_request("invalid{{{", "/workspace/data.json");
        let policy = RuntimePolicy::sandbox("/workspace");

        let result = invoke_tool(&store, &request, &policy, |_, _| {
            (2, String::new(), "jq: error: syntax error".into())
        }).unwrap();

        assert!(!result.success);
        assert_eq!(result.exit_code, 2);
        assert_eq!(result.proof.exit_code, 2);
        assert!(result.stderr.contains("syntax error"));
    }

    #[test]
    fn invoke_digest_deterministic() {
        let manifest = jq_manifest();
        let request = jq_request(".x", "/workspace/f.json");
        let d1 = invoke_digest(&manifest, &request);
        let d2 = invoke_digest(&manifest, &request);
        assert_eq!(d1, d2);
    }

    #[test]
    fn invoke_proof_json_roundtrip() {
        let store = setup_jq_store();
        let request = jq_request(".", "/workspace/test.json");
        let policy = RuntimePolicy::sandbox("/workspace");

        let result = invoke_tool(&store, &request, &policy, |_, _| {
            (0, "ok".into(), String::new())
        }).unwrap();

        let json = serde_json::to_string_pretty(&result.proof).unwrap();
        let parsed: InvokeProof = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.tool_name, "jq");
        assert_eq!(parsed.invoke_digest, result.proof.invoke_digest);
    }

    // ---- Request ID preserved ----

    #[test]
    fn request_id_preserved() {
        let store = setup_jq_store();
        let mut request = jq_request(".", "/workspace/f.json");
        request.request_id = "unique-req-42".into();
        let policy = RuntimePolicy::sandbox("/workspace");

        let result = invoke_tool(&store, &request, &policy, |_, _| {
            (0, "ok".into(), String::new())
        }).unwrap();

        assert_eq!(result.request_id, "unique-req-42");
    }

    // ---- Bundle invocation ----

    #[test]
    fn bundle_command_resolves_to_parent() {
        let mut store = ToolStore::new();
        let manifest = coreutils_manifest();
        let policy = InstallPolicy::default_policy();
        install_tool(&mut store, &manifest, 500_000, &policy);

        let request = InvokeRequest {
            command: "cat".into(),
            args: vec!["/workspace/file.txt".into()],
            cwd: "/workspace".into(),
            env: BTreeMap::new(),
            stdin: None,
            request_id: "req-cat".into(),
        };
        let rpolicy = RuntimePolicy::sandbox("/workspace");

        let result = invoke_tool(&store, &request, &rpolicy, |m, _| {
            assert_eq!(m.name, "coreutils");
            (0, "file contents".into(), String::new())
        }).unwrap();

        assert!(result.success);
        assert_eq!(result.tool_name, "coreutils");
    }
}
