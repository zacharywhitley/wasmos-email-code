//! Wire types shared between the daemon and its clients.
//!
//! Deliberately minimal. These are the only shapes that cross
//! the UDS boundary. Changing any of them is a boundary-breaking
//! change the client and server must agree on in lockstep.

use serde::{Deserialize, Serialize};

/// Daemon identity. Served from `GET /_meta`. The client uses it
/// to confirm it is talking to the right daemon (right state
/// root, same schema version).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DaemonMeta {
    pub schema: String,
    pub daemon_pid: i32,
    pub state_root: String,
    pub platform: String,
    pub started_at_unix: u64,
}

pub const SCHEMA_VERSION: &str = "wasmos.machine.daemon.v5";

/// Request body for `POST /machines/:urn/realize`.
///
/// A machine is identified by URN only; the daemon owns the
/// realization, not the spec. Slice 4 adds the machine's durable
/// storage directory — a path on the host, owned by the machine
/// (NOT the realization), that outlives any one realization. The
/// daemon mounts it into the guest as a single WASI preopen
/// grant (hard-wired, used solely to validate M1-13; the general
/// `AuthoritySnapshot → provider` translator remains open).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RealizeRequest {
    /// Optional provider hint. If omitted, the daemon picks a
    /// provider by platform.
    pub provider_hint: Option<String>,
    /// Absolute host path to the machine's durable storage
    /// directory. The daemon exposes it to the realization as
    /// a single preopen; the directory itself is NOT owned or
    /// managed by the daemon.
    pub machine_durable_dir: Option<String>,
}

/// Response body for `POST /machines/:urn/realize` and
/// `GET /machines/:urn`.
///
/// `state` is the observed state at the moment of the response.
/// It is NOT read from the daemon's in-memory bookkeeping alone;
/// providers probe their own realization (e.g. `kill(pid, 0)`,
/// Firecracker API) before answering.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MachineState {
    pub machine_urn: String,
    pub instance_id: String,
    pub provider: String,
    pub state: RuntimeState,
    pub pid: Option<i32>,
    /// The host-side durable storage directory the realization
    /// is attached to, if any. Mirrors the request field so the
    /// reconciler can report "machine-durable storage attached
    /// at <path>" as an observation.
    pub machine_durable_dir: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// What the daemon observed about a realization. Mirrors the
/// shape the reconciler cares about; the daemon translates
/// provider-specific liveness answers into this.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeState {
    /// The runtime realization exists and the provider probed
    /// it just now and it is alive.
    Running,
    /// The provider has a record of this URN but the runtime is
    /// no longer alive (crashed, exited, torn down out-of-band).
    Dead,
    /// The daemon has no record of ever having realized this URN.
    Absent,
}

/// Error body for 4xx/5xx responses.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DaemonError {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub substrate_gap: Option<String>,
}

// ----------------------------------------------------------------
// Capability-startup wire types — slice 6.
// ----------------------------------------------------------------

/// Request body for `POST /machines/:urn/capabilities/:cap/start`.
///
/// The artifact path is machine-owned (slice 5 wrote it); the
/// daemon does NOT discover artifacts on its own.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct StartCapabilityRequest {
    pub artifact_path: String,
}

/// Response for both `POST .../start` and `GET .../capabilities/:cap`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CapabilityInstanceState {
    pub machine_urn: String,
    pub capability_id: String,
    pub instance_id: String,
    pub provider: String,
    pub state: RuntimeState,
    pub pid: Option<i32>,
    #[serde(default)]
    pub notes: Vec<String>,
}

// ----------------------------------------------------------------
// Session wire types — slice 7.
// ----------------------------------------------------------------

/// Request body for `POST /machines/:urn/sessions`.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct AttachSessionRequest {
    /// Bin dirs under the machine's durable storage that should
    /// be prepended to the session's PATH. The shell discovers
    /// these via the slice-5 provisioner registry.
    #[serde(default)]
    pub provisioned_capability_bin_dirs: Vec<String>,
    /// Human-readable machine name — used by the session for
    /// future-prompt-shaped work. The daemon does not read this
    /// yet in slice 7.
    #[serde(default)]
    pub machine_name: String,
    /// If present, the client wants an interactive PTY session.
    /// If absent, the daemon spawns bash with piped stdin/stdout
    /// (slice-7 non-interactive byte path).
    #[serde(default)]
    pub terminal: Option<TerminalRequest>,
}

/// Client-side terminal properties the session should inherit.
/// Deliberately narrow — the slice-8 session grants terminal
/// semantics, it does not inherit host env wholesale.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TerminalRequest {
    pub cols: u16,
    pub rows: u16,
    /// `$TERM` value. The daemon reads this into the session's
    /// env; a sane default like `xterm-256color` is appropriate
    /// when the client cannot determine it.
    pub term: String,
}

/// Body for `POST /machines/:urn/sessions/:sid/resize` — the
/// first session-level control-plane message.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ResizeRequest {
    pub cols: u16,
    pub rows: u16,
}

/// Response for `POST /machines/:urn/sessions`,
/// `GET /machines/:urn/sessions/:sid`, and
/// `DELETE /machines/:urn/sessions/:sid`.
///
/// `io_socket_path` is the per-session UDS the client must
/// connect to for the raw bidirectional byte stream.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SessionState {
    pub machine_urn: String,
    pub instance_id: String,
    pub session_id: String,
    pub provider: String,
    pub state: RuntimeState,
    pub pid: Option<i32>,
    pub io_socket_path: String,
    #[serde(default)]
    pub notes: Vec<String>,
}
