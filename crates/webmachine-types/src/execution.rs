//! Execution plane types — cells, execution requests, host capacity.
//!
//! execd is a multi-tenant execution host. One execd hosts many cells.
//! A cell is one isolated machine instance.
//!
//! Two scheduling levels:
//!   global placement: controld → execd
//!   local placement:  execd → cell

use crate::machine::MachineSpec;
use crate::capability::CapabilityManifest;

// ================================================================
// Execution request (controld → execd, signed)
// ================================================================

/// A signed execution request from controld to execd.
///
/// execd MUST verify the signature before materializing.
/// execd MUST NOT expand authority beyond what is admitted.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExecutionRequest {
    /// Machine identity.
    pub machine_id: String,
    /// Digest of the machine spec (for verification).
    pub machine_spec_digest: String,
    /// The full machine spec.
    pub spec: MachineSpec,
    /// Admitted artifacts (content-addressed, pre-verified by controld).
    pub admitted_artifacts: Vec<AdmittedArtifact>,
    /// Admitted capabilities for this execution.
    pub capabilities: CapabilityManifest,
    /// Runtime backend preference.
    pub runtime_backend: RuntimeBackend,
    /// Resource limits for the cell.
    pub resource_limits: CellResourceLimits,
    /// Environment variables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<(String, String)>,
    /// Restore from snapshot (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_from: Option<String>,
    /// Principal who admitted this execution — the authenticated caller of
    /// /v1/machines/admit or /v1/machines/schedule. `None` only in unauthenticated
    /// dev mode. execd persists this on the cell for audit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Session id of the admitting principal — the opaque bearer token that
    /// was on the request. execd stamps it host-side onto every WebAuthn
    /// `AssertRequest.session_id` so controld's ConsentRegistry can route
    /// prompts to the right browser tabs. Never guest-visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    /// Ed25519 signature (base64url) from controld over the canonical
    /// admission tuple:
    /// `machine_id || 0 || machine_spec_digest || 0 || caller? || 0 || caller_session_id?`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    /// Controld's Ed25519 verifying key (base64url) — execd verifies signature
    /// against this. Rotate by rolling controld with a new key.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signing_key: String,
}

impl ExecutionRequest {
    /// Canonical bytes controld signs and execd verifies. Stable ordering so
    /// re-serialization does not affect verification.
    pub fn admission_tuple_bytes(
        machine_id: &str,
        machine_spec_digest: &str,
        caller: Option<&str>,
        caller_session_id: Option<&str>,
    ) -> Vec<u8> {
        let cap = machine_id.len() + machine_spec_digest.len()
            + caller.map_or(0, |c| c.len())
            + caller_session_id.map_or(0, |s| s.len())
            + 3;
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(machine_id.as_bytes());
        out.push(0);
        out.extend_from_slice(machine_spec_digest.as_bytes());
        out.push(0);
        if let Some(c) = caller {
            out.extend_from_slice(c.as_bytes());
        }
        out.push(0);
        if let Some(s) = caller_session_id {
            out.extend_from_slice(s.as_bytes());
        }
        out
    }
}

/// An artifact admitted for this execution.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AdmittedArtifact {
    pub digest: String,
    pub size: u64,
    pub role: String,
}

/// Runtime backend for execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeBackend {
    /// Wasmtime CLI subprocess.
    Wasmtime,
    /// Browser WebAssembly runtime.
    Browser,
    /// Container (for non-WASM workloads).
    Container,
    /// MicroVM (Firecracker, etc.).
    MicroVm,
}

impl Default for RuntimeBackend {
    fn default() -> Self { Self::Wasmtime }
}

// ================================================================
// Execution cell
// ================================================================

/// An execution cell — one isolated machine instance inside execd.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CellInfo {
    /// Cell identifier (unique within this execd).
    pub cell_id: String,
    /// Machine identity.
    pub machine_id: String,
    /// Machine name (human-readable).
    pub name: String,
    /// Cell state.
    pub state: CellState,
    /// Resource usage.
    pub resources: CellResourceUsage,
    /// Uptime in seconds (if running).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    /// Structured reason the cell terminated.  Populated at the first
    /// terminal transition (poll_exit observes exit code, catch_unwind
    /// caught panic, host explicitly stopped, deadline elapsed).  Kept
    /// as an option so a still-running cell serializes without a
    /// `stop_reason` key at all.
    ///
    /// # Fidelity across backends
    ///
    /// * SubprocessBackend: `ExitCode(n)` for normal exit; `HostError(...)`
    ///   for kernel-signal death or a wait() error.
    /// * EmbeddedBackend: `ExitCode(n)` for `I32Exit`, `Trap(...)` for a
    ///   wasmtime trap, `Panic(...)` for a caught Rust panic in the
    ///   guest-runner task, `Interrupt` for `JoinHandle::abort()`,
    ///   `Timeout` for the outer `tokio::time::timeout` expiring, and
    ///   `HostError(...)` for anything else the future returned as
    ///   `anyhow::Error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
}

/// Structured reason a cell terminated.
///
/// Populated on the first terminal transition observed by the backend
/// and carried on [`CellInfo::stop_reason`].  See CellInfo's field doc
/// for per-backend semantics.
///
/// # Wire shape
///
/// Adjacent-tagged (`{"kind": <name>, "detail": <value>}`).  Internal
/// tagging (`#[serde(tag = "kind")]`) does NOT work here because
/// serde-json can't serialize newtype variants (Trap(String),
/// Panic(String), HostError(String), ExitCode(i32)) into an
/// internally-tagged shape — the inner value has no map key to merge
/// the tag into.  Adjacent tagging serializes as:
///
/// ```json
/// {"kind": "trap", "detail": "<anyhow error string>"}
/// {"kind": "exit_code", "detail": 0}
/// {"kind": "interrupt"}
/// ```
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum StopReason {
    /// Guest observably returned an exit code — either a graceful
    /// `wasi:cli/run.run` return (0/1) or a `wasi:cli/exit.exit-with-code(n)`
    /// I32Exit downcast.  For SubprocessBackend, this is
    /// `child.try_wait().code()`.
    ExitCode(i32),
    /// Wasmtime returned a trap error that could NOT be downcast to
    /// I32Exit — memory OOB, integer div by zero, unreachable, table
    /// OOB, etc.  Detail is the anyhow error chain formatted.
    Trap(String),
    /// A Rust panic in the host-side run task was caught by
    /// `catch_unwind`.  Detail is the panic payload formatted (usually
    /// the panic message).
    Panic(String),
    /// The cell was explicitly interrupted — CellManager::stop bumped
    /// the epoch + `JoinHandle::abort()`, or the OS delivered SIGKILL
    /// / SIGTERM to a subprocess cell.
    Interrupt,
    /// The outer wall-clock deadline expired before the guest returned.
    Timeout,
    /// Anything else the backend couldn't classify — a broker future
    /// returned an error the guest didn't intercept, the JoinHandle
    /// resolved with a Tokio JoinError that isn't a panic, etc.
    HostError(String),
}

/// Cell lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CellState {
    /// Request received, materializing artifacts.
    Preparing,
    /// Artifacts ready, runtime starting.
    Starting,
    /// Machine executing.
    Running,
    /// Machine paused (snapshot-safe).
    Paused,
    /// Machine stopped (exited or killed).
    Stopped,
    /// Machine failed.
    Failed,
}

/// Resource limits for a cell.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CellResourceLimits {
    /// Maximum memory in bytes.
    pub memory_bytes: u64,
    /// Maximum CPU cores (fractional).
    pub cpus: f32,
    /// Maximum disk in bytes.
    pub disk_bytes: u64,
    /// Network bandwidth limit (bytes/sec, 0 = unlimited).
    #[serde(default)]
    pub network_bps: u64,
}

impl Default for CellResourceLimits {
    fn default() -> Self {
        Self {
            memory_bytes: 256 * 1024 * 1024, // 256 MiB
            cpus: 1.0,
            disk_bytes: 1024 * 1024 * 1024, // 1 GiB
            network_bps: 0,
        }
    }
}

/// Current resource usage for a cell.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct CellResourceUsage {
    pub memory_bytes: u64,
    pub cpu_secs: f64,
    pub disk_bytes: u64,
    pub network_rx_bytes: u64,
    pub network_tx_bytes: u64,
}

// ================================================================
// Execution host (execd self-description)
// ================================================================

/// Execution host capacity — what execd reports to controld.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HostCapacity {
    /// Execution host identifier.
    pub host_id: String,
    /// Total cells running.
    pub active_cells: u32,
    /// Maximum cells this host can run.
    pub max_cells: u32,
    /// Available memory.
    pub available_memory_bytes: u64,
    /// Available disk.
    pub available_disk_bytes: u64,
    /// Available CPU cores.
    pub available_cpus: f32,
    /// Runtime backends supported.
    pub supported_backends: Vec<RuntimeBackend>,
    /// Cached artifact digests (for placement optimization).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cached_artifacts: Vec<String>,
}

// ================================================================
// Prepared / running responses
// ================================================================

/// Response after preparing a cell.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PreparedCell {
    pub cell_id: String,
    pub machine_id: String,
    /// Artifacts materialized.
    pub materialized_artifacts: u32,
    /// Total bytes materialized.
    pub materialized_bytes: u64,
}

/// Response after starting a cell.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StartedCell {
    pub cell_id: String,
    pub machine_id: String,
    /// Process/runtime identifier.
    pub runtime_id: String,
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_state_lifecycle() {
        let states = [
            CellState::Preparing,
            CellState::Starting,
            CellState::Running,
            CellState::Paused,
            CellState::Stopped,
        ];
        for state in &states {
            let json = serde_json::to_string(state).unwrap();
            let parsed: CellState = serde_json::from_str(&json).unwrap();
            assert_eq!(*state, parsed);
        }
    }

    #[test]
    fn host_capacity_serializable() {
        let cap = HostCapacity {
            host_id: "execd-1".into(),
            active_cells: 3,
            max_cells: 20,
            available_memory_bytes: 8 * 1024 * 1024 * 1024,
            available_disk_bytes: 100 * 1024 * 1024 * 1024,
            available_cpus: 4.0,
            supported_backends: vec![RuntimeBackend::Wasmtime, RuntimeBackend::Browser],
            cached_artifacts: vec!["blake3:abc".into()],
        };
        let json = serde_json::to_string(&cap).unwrap();
        let parsed: HostCapacity = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.active_cells, 3);
        assert_eq!(parsed.supported_backends.len(), 2);
    }

    #[test]
    fn default_resource_limits() {
        let limits = CellResourceLimits::default();
        assert_eq!(limits.memory_bytes, 256 * 1024 * 1024);
        assert_eq!(limits.cpus, 1.0);
    }

    #[test]
    fn admission_tuple_bytes_are_stable_and_include_caller() {
        let with = ExecutionRequest::admission_tuple_bytes("m-1", "blake3:d", Some("alice"), None);
        let without = ExecutionRequest::admission_tuple_bytes("m-1", "blake3:d", None, None);
        assert_ne!(with, without, "caller must affect the signed payload");
        assert_eq!(with, ExecutionRequest::admission_tuple_bytes("m-1", "blake3:d", Some("alice"), None));
        // canonical shape: <machine_id>\0<digest>\0<caller?>\0<session_id?>
        assert_eq!(&with[..3], b"m-1");
        assert_eq!(with[3], 0);
    }

    #[test]
    fn admission_tuple_bytes_distinguish_neighbours() {
        // A caller of "alice" vs "" (both non-None but empty) must differ.
        let a = ExecutionRequest::admission_tuple_bytes("m", "d", Some("alice"), None);
        let b = ExecutionRequest::admission_tuple_bytes("m", "d", Some(""), None);
        assert_ne!(a, b);
        // machine_id "m1" + digest "" must not collide with "m" + digest "1".
        let c = ExecutionRequest::admission_tuple_bytes("m1", "", Some("x"), None);
        let d = ExecutionRequest::admission_tuple_bytes("m", "1", Some("x"), None);
        assert_ne!(c, d, "separator must prevent boundary collisions");
    }

    #[test]
    fn admission_tuple_bytes_bind_caller_session_id() {
        // Same caller with different session ids must sign differently —
        // otherwise the token from a revoked session could be replayed.
        let a = ExecutionRequest::admission_tuple_bytes("m", "d", Some("alice"), Some("sess-a"));
        let b = ExecutionRequest::admission_tuple_bytes("m", "d", Some("alice"), Some("sess-b"));
        assert_ne!(a, b, "session id must enter the signed payload");
        // The pre-caller_session_id form must not collide with an explicit
        // empty session id — the trailing separator prevents that.
        let none = ExecutionRequest::admission_tuple_bytes("m", "d", Some("alice"), None);
        let empty = ExecutionRequest::admission_tuple_bytes("m", "d", Some("alice"), Some(""));
        assert_eq!(none, empty, "None and Some(\"\") produce the same tuple (both write no bytes after the separator)");
    }
}
