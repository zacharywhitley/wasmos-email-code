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

pub const SCHEMA_VERSION: &str = "wasmos.machine.daemon.v1";

/// Request body for `POST /machines/:urn/realize`.
///
/// Deliberately spare for slice 3. A machine is identified by
/// URN only; the daemon does not accept the full `MachineSpec`
/// here because it owns the realization, not the spec.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RealizeRequest {
    /// Optional provider hint. If omitted, the daemon picks a
    /// provider by platform (Firecracker on Linux, Wasmtime
    /// elsewhere). Explicit values: `"wasmtime"`, `"firecracker"`.
    pub provider_hint: Option<String>,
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
