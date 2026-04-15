//! Snapshot interface — Phase 5 stubs for the Execution Substrate
//! Interface.
//!
//! §16 reserves room for snapshot support but leaves the format
//! and semantics explicitly deferred in v1.  This module defines
//! the public type surface ([`SnapshotMetadata`], [`SnapshotHandle`],
//! [`SnapshotError`]) plus the default trait hooks on
//! [`super::backend::ExecutionBackend`] — both default to
//! [`SnapshotError::UnsupportedByBackend`] so Phase 5 ships
//! compilable-and-callable stubs without a working implementation.
//!
//! Phase 6+ work that wants real snapshots must:
//!
//!   1. Serialise the execution core's state (CPU registers, guest
//!      memory, device state references).
//!   2. Capture the lifecycle state and pending event queue.
//!   3. Populate [`SnapshotMetadata`] with id, totals, and backend
//!      identity so snapshots can be refused when loaded into an
//!      incompatible backend.
//!
//! The controller's
//! [`super::executor::ExecutionController::snapshot`] currently
//! requires the machine to be in a non-running state before asking
//! the backend — running snapshots would require thread interlocks
//! we don't have yet.

use super::types::LifecycleState;

// ----------------------------------------------------------------
// SnapshotMetadata
// ----------------------------------------------------------------

/// Metadata accompanying one substrate snapshot.
///
/// The metadata is substrate-owned and stable across backends; the
/// raw bytes in [`SnapshotHandle::bytes`] are backend-private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotMetadata {
    pub machine_id: String,
    /// Caller-assigned id — the substrate stores this verbatim and
    /// uses it for diagnostics.  Two snapshots from the same
    /// machine should have different ids.
    pub snapshot_id: String,
    /// Lifecycle state captured in the snapshot.  Restored machines
    /// re-enter this state on successful `restore`.
    pub lifecycle_state: LifecycleState,
    /// Cumulative steps at snapshot time.  Used to validate that a
    /// restore replays against the correct point in time.
    pub total_steps: u64,
    /// Id of the execution backend that produced the snapshot.
    /// Snapshots are generally not cross-backend compatible;
    /// `restore` refuses mismatched backends.
    pub backend_id: String,
    pub notes: Vec<String>,
}

// ----------------------------------------------------------------
// SnapshotHandle
// ----------------------------------------------------------------

/// Opaque snapshot payload plus its metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotHandle {
    pub metadata: SnapshotMetadata,
    /// Backend-defined serialisation.  The substrate treats these
    /// bytes as opaque; only the owning backend can interpret them.
    pub bytes: Vec<u8>,
}

// ----------------------------------------------------------------
// SnapshotError
// ----------------------------------------------------------------

/// Errors produced by snapshot / restore operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// The backend does not support snapshots.  This is the v1
    /// default for every backend.
    UnsupportedByBackend { backend_id: String },
    /// Machine is not in a state that allows snapshotting — e.g.
    /// `Running` (must pause first) or `Stopped` (no live state).
    InvalidState {
        machine_id: String,
        state: LifecycleState,
    },
    /// Snapshot bytes are malformed or produced by an incompatible
    /// backend.  Carries a human-readable reason.
    InvalidSnapshot { reason: String },
    /// Backend raised an internal error during snapshot/restore.
    BackendError { reason: String },
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedByBackend { backend_id } => write!(
                f,
                "backend '{backend_id}' does not support snapshots"
            ),
            Self::InvalidState { machine_id, state } => write!(
                f,
                "machine '{machine_id}' cannot be snapshotted in state {state}"
            ),
            Self::InvalidSnapshot { reason } => {
                write!(f, "invalid snapshot: {reason}")
            }
            Self::BackendError { reason } => {
                write!(f, "snapshot backend error: {reason}")
            }
        }
    }
}

impl std::error::Error for SnapshotError {}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_by_backend_display_includes_id() {
        let e = SnapshotError::UnsupportedByBackend {
            backend_id: "v86-core".into(),
        };
        assert!(e.to_string().contains("v86-core"));
    }

    #[test]
    fn invalid_state_display_includes_state() {
        let e = SnapshotError::InvalidState {
            machine_id: "m0".into(),
            state: LifecycleState::Running,
        };
        let s = e.to_string();
        assert!(s.contains("m0"));
        assert!(s.contains("running"));
    }
}
