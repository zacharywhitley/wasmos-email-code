//! H1.3 — WIT boundary contracts.
//!
//! Defines the Rust-side types that model the WIT interfaces
//! between the portable WASM control plane and the non-portable
//! host adapter.
//!
//! The control plane (host-service.wasm) imports these interfaces.
//! The host runtime exports them.
//!
//! Key split: portable policy/control vs non-portable host authority.

use super::request::*;
use super::admission::*;

// ================================================================
// machine-control interface
// ================================================================

/// Machine lifecycle operations.
/// WIT: interface machine-control { ... }
pub trait MachineControl {
    fn admit(&self, req: &StartRequest) -> Result<AdmissionOutcome, ControlError>;
    fn start(&self, plan: &StartPlan) -> Result<String, ControlError>; // -> instance_id
    fn stop(&self, instance_id: &str) -> Result<(), ControlError>;
    fn status(&self, instance_id: &str) -> Result<InstanceInfo, ControlError>;
    fn snapshot(&self, instance_id: &str) -> Result<SnapshotResult, ControlError>;
}

/// Instance info returned by status queries.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstanceInfo {
    pub instance_id: String,
    pub machine_id: String,
    pub state: InstanceState,
    pub exit_code: Option<i32>,
    pub uptime_ms: u64,
}

/// Snapshot result.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SnapshotResult {
    pub snapshot_id: String,
    pub digest: String,
    pub size: u64,
}

// ================================================================
// artifact-store interface
// ================================================================

/// Artifact resolution and verification.
/// WIT: interface artifact-store { ... }
pub trait ArtifactStore {
    fn resolve(&self, digest: &str) -> Result<ResolvedBlob, StoreError>;
    fn verify(&self, digest: &str, data: &[u8]) -> Result<(), StoreError>;
    fn has(&self, digest: &str) -> bool;
}

/// A resolved blob ready for use.
#[derive(Debug, Clone)]
pub struct ResolvedBlob {
    pub digest: String,
    pub size: u64,
    pub local_path: String,
}

// ================================================================
// host-spawn interface
// ================================================================

/// Process spawning on the host.
/// WIT: interface host-spawn { ... }
pub trait HostSpawn {
    fn spawn(&self, plan: &LaunchPlan) -> Result<ProcessHandle, SpawnError>;
    fn wait(&self, handle: &ProcessHandle) -> Result<ExitResult, SpawnError>;
    fn kill(&self, handle: &ProcessHandle) -> Result<(), SpawnError>;
}

/// Launch plan for the host runtime.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LaunchPlan {
    pub runtime: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub dir_mounts: Vec<DirMount>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DirMount {
    pub host_path: String,
    pub guest_path: String,
    pub read_only: bool,
}

/// Handle to a spawned process.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProcessHandle {
    pub pid: u32,
    pub instance_id: String,
}

/// Exit result from a completed process.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExitResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

// ================================================================
// host-storage interface
// ================================================================

/// Disk and storage operations on the host.
/// WIT: interface host-storage { ... }
pub trait HostStorage {
    fn create_disk(&self, spec: &DiskSpec) -> Result<DiskHandle, StorageError>;
    fn attach_disk(&self, instance_id: &str, disk: &DiskHandle) -> Result<(), StorageError>;
    fn detach_disk(&self, instance_id: &str, disk: &DiskHandle) -> Result<(), StorageError>;
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiskSpec {
    pub name: String,
    pub size_bytes: u64,
    pub mode: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiskHandle {
    pub disk_id: String,
    pub path: String,
}

// ================================================================
// secret-broker interface
// ================================================================

/// Secret delegation without exposing raw credentials.
/// WIT: interface secret-broker { ... }
pub trait SecretBroker {
    fn issue_delegation(&self, policy: &SecretPolicy) -> Result<DelegatedSecret, SecretError>;
    fn revoke(&self, delegation_id: &str) -> Result<(), SecretError>;
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SecretPolicy {
    pub scope: String,
    pub expires_in_secs: u64,
    pub allowed_operations: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DelegatedSecret {
    pub delegation_id: String,
    pub scope: String,
    pub expires_at: String,
    /// Opaque token — the machine never sees the raw credential.
    pub token: String,
}

// ================================================================
// webauthn-broker interface
// ================================================================
//
// The host-side broker trait is `webmachine_webauthn::HostWebauthnBroker`
// (async, canonical). The wit-boundary spec-mirror that used to live here
// was deleted on 2026-07-06 — Phase 0 of the embedding migration. The
// authoritative source of truth is now:
//   - wit/webauthn-broker.wit               (interface contract)
//   - webmachine-webauthn::broker           (host-side impl trait + types)
//   - webmachine-webauthn::user_consent     (UserConsent transport trait)
//
// Once wasmtime::component::bindgen! generates the guest-import Host trait
// under the embedded runtime, the generated types will be re-exported from
// v86-component::host_service instead of hand-mirrored here.

// ================================================================
// Error types
// ================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    NotFound { detail: String },
    Denied { reason: String },
    InternalError { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    NotFound { digest: String },
    VerifyFailed { expected: String, computed: String },
    IoError { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnError {
    LaunchFailed { detail: String },
    Timeout,
    ProcessNotFound { pid: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    AllocationFailed { detail: String },
    DiskNotFound { disk_id: String },
    AttachFailed { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretError {
    ScopeNotPermitted { scope: String },
    BrokerUnavailable,
    DelegationExpired { delegation_id: String },
}


// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Interface type tests ----

    #[test]
    fn launch_plan_json_roundtrip() {
        let plan = LaunchPlan {
            runtime: "wasmtime".into(),
            args: vec!["run".into(), "--dir=.".into()],
            env: vec![("WEBMACHINE_ID".into(), "blake3:abc".into())],
            cwd: "/workspace".into(),
            dir_mounts: vec![DirMount {
                host_path: "/tmp/workspace".into(),
                guest_path: "/workspace".into(),
                read_only: false,
            }],
        };

        let json = serde_json::to_string_pretty(&plan).unwrap();
        let parsed: LaunchPlan = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.runtime, "wasmtime");
        assert_eq!(parsed.dir_mounts.len(), 1);
    }

    #[test]
    fn instance_info_json_roundtrip() {
        let info = InstanceInfo {
            instance_id: "wm-01J".into(),
            machine_id: "blake3:abc".into(),
            state: InstanceState::Running,
            exit_code: None,
            uptime_ms: 5000,
        };

        let json = serde_json::to_string(&info).unwrap();
        let parsed: InstanceInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.state, InstanceState::Running);
    }

    #[test]
    fn delegated_secret_json_roundtrip() {
        let secret = DelegatedSecret {
            delegation_id: "del-001".into(),
            scope: "llm:anthropic".into(),
            expires_at: "2026-04-25T02:00:00Z".into(),
            token: "opaque-token-xxx".into(),
        };

        let json = serde_json::to_string_pretty(&secret).unwrap();
        let parsed: DelegatedSecret = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.scope, "llm:anthropic");
        assert_eq!(parsed.delegation_id, "del-001");
    }

    #[test]
    fn snapshot_result_json_roundtrip() {
        let snap = SnapshotResult {
            snapshot_id: "snap-001".into(),
            digest: "blake3:deadbeef".into(),
            size: 512_000_000,
        };

        let json = serde_json::to_string(&snap).unwrap();
        let parsed: SnapshotResult = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.digest, "blake3:deadbeef");
    }

    #[test]
    fn disk_spec_json_roundtrip() {
        let spec = DiskSpec {
            name: "workspace".into(),
            size_bytes: 20 * 1024 * 1024 * 1024,
            mode: "read-write".into(),
        };

        let json = serde_json::to_string(&spec).unwrap();
        let parsed: DiskSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "workspace");
    }

    // ---- Error classification ----

    #[test]
    fn error_types_distinct() {
        let ctrl = ControlError::Denied { reason: "test".into() };
        let store = StoreError::NotFound { digest: "blake3:x".into() };
        let spawn = SpawnError::Timeout;
        let storage = StorageError::AllocationFailed { detail: "full".into() };
        let secret = SecretError::BrokerUnavailable;

        // Each is a distinct type — cannot be confused
        assert_eq!(ctrl, ControlError::Denied { reason: "test".into() });
        assert_eq!(store, StoreError::NotFound { digest: "blake3:x".into() });
        assert_eq!(spawn, SpawnError::Timeout);
        assert_eq!(storage, StorageError::AllocationFailed { detail: "full".into() });
        assert_eq!(secret, SecretError::BrokerUnavailable);
        // WebauthnError moved to webmachine-webauthn — see Phase 0 hygiene commit.
    }

    // ---- WebAuthn broker types moved to webmachine-webauthn (Phase 0) ----

    // ---- Secret policy ----

    #[test]
    fn secret_policy_json_roundtrip() {
        let policy = SecretPolicy {
            scope: "llm:anthropic".into(),
            expires_in_secs: 7200,
            allowed_operations: vec!["chat".into(), "complete".into()],
        };

        let json = serde_json::to_string(&policy).unwrap();
        let parsed: SecretPolicy = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.scope, "llm:anthropic");
        assert_eq!(parsed.allowed_operations.len(), 2);
    }
}
