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

/// Brokered WebAuthn (FIDO2) assertion for the guest.
/// WIT: interface webauthn-broker { ... }
///
/// The guest never touches raw credential material. Two modes, selected by the
/// host from the session's grants (never the guest):
///   - UserConsent: broker pushes challenge to admitting user's browser; user taps.
///   - DeviceKey:   host holds credential (per-machine or per-cell) and signs.
pub trait WebauthnBroker {
    fn assert(&self, req: &AssertRequest) -> Result<DelegatedAssertion, WebauthnError>;
    fn list_credentials(&self, session_id: &str) -> Result<Vec<CredentialSummary>, WebauthnError>;
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AssertRequest {
    pub relying_party: String,
    /// 32-byte challenge, base64url-encoded.
    pub challenge: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DelegatedAssertion {
    /// Base64url-encoded credential id.
    pub credential_id: String,
    /// Base64url-encoded signature.
    pub signature: String,
    /// Base64url-encoded clientDataJSON.
    pub client_data_json: String,
    /// Base64url-encoded authenticatorData.
    pub authenticator_data: String,
    pub issued_at_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CredentialSummary {
    pub credential_id: String,
    pub relying_party: String,
    /// "user-consent" or "device-key".
    pub mode: String,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebauthnError {
    RelyingPartyNotAllowed { relying_party: String },
    NoCredential { relying_party: String },
    UserDeclined,
    Timeout,
    SessionRevoked { session_id: String },
    BrokerError { detail: String },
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
        let webauthn = WebauthnError::UserDeclined;

        // Each is a distinct type — cannot be confused
        assert_eq!(ctrl, ControlError::Denied { reason: "test".into() });
        assert_eq!(store, StoreError::NotFound { digest: "blake3:x".into() });
        assert_eq!(spawn, SpawnError::Timeout);
        assert_eq!(storage, StorageError::AllocationFailed { detail: "full".into() });
        assert_eq!(secret, SecretError::BrokerUnavailable);
        assert_eq!(webauthn, WebauthnError::UserDeclined);
    }

    // ---- WebAuthn broker types ----

    #[test]
    fn assert_request_roundtrip() {
        let req = AssertRequest {
            relying_party: "example.com".into(),
            challenge: "Y2hhbGxlbmdlLTMy".into(),
            session_id: "sess-abc".into(),
            purpose: Some("sign in to example".into()),
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: AssertRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.relying_party, "example.com");
        assert_eq!(parsed.purpose.as_deref(), Some("sign in to example"));
    }

    #[test]
    fn delegated_assertion_roundtrip() {
        let a = DelegatedAssertion {
            credential_id: "cred-b64".into(),
            signature: "sig-b64".into(),
            client_data_json: "cdj-b64".into(),
            authenticator_data: "ad-b64".into(),
            issued_at_ms: 1_720_000_000_000,
        };
        let json = serde_json::to_string(&a).unwrap();
        let parsed: DelegatedAssertion = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.credential_id, "cred-b64");
        assert_eq!(parsed.issued_at_ms, 1_720_000_000_000);
    }

    /// Trait-object test stub — proves the trait is object-safe and gives
    /// downstream code a starting point for real implementations.
    struct DenyingWebauthnBroker;
    impl WebauthnBroker for DenyingWebauthnBroker {
        fn assert(&self, req: &AssertRequest) -> Result<DelegatedAssertion, WebauthnError> {
            Err(WebauthnError::RelyingPartyNotAllowed {
                relying_party: req.relying_party.clone(),
            })
        }
        fn list_credentials(&self, _session_id: &str) -> Result<Vec<CredentialSummary>, WebauthnError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn webauthn_broker_is_object_safe_and_denies_by_default() {
        let broker: Box<dyn WebauthnBroker> = Box::new(DenyingWebauthnBroker);
        let err = broker.assert(&AssertRequest {
            relying_party: "example.com".into(),
            challenge: "c".into(),
            session_id: "s".into(),
            purpose: None,
        }).unwrap_err();
        assert_eq!(err, WebauthnError::RelyingPartyNotAllowed { relying_party: "example.com".into() });
        assert_eq!(broker.list_credentials("s").unwrap(), Vec::new());
    }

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
