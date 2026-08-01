//! Continuity lifecycle events surfaced for audit.
//!
//! Every significant transition in a migration produces one variant of
//! [`ContinuityEvent`]. In WasmOS these events feed the existing
//! audit/secure-log infrastructure (`wasmos-bootstrap-log` and downstream
//! sinks); in isolation the events are just carried on a channel or
//! written to stderr.
//!
//! The variants deliberately mirror the lifecycle list in the design brief
//! so tests and reviews can pattern-match against the specification.

use serde::{Deserialize, Serialize};

use crate::identity::{Generation, WorkloadId};

/// A single event on the continuity audit timeline.
///
/// Every significant transition in a freeze / handoff / restore cycle
/// produces exactly one variant. Consumers pattern-match to build
/// tracing spans, secure-log entries, or replayable transcripts.
///
/// Non-exhaustive so future phases can add variants (e.g. `GraphReconstructed`,
/// `FeaturePreflightFailed`) without breaking pattern matches guarded by
/// `#[non_exhaustive]`-aware wildcards.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum ContinuityEvent {
    /// The substrate has asked the workload to steer toward a safe point.
    /// Fires once per freeze attempt, before any snapshotting.
    FreezeRequested {
        /// Workload being frozen.
        workload_id: WorkloadId,
        /// Generation the source is currently executing under.
        source_generation: Generation,
        /// Optional human-readable reason surfaced to operators.
        reason: Option<String>,
    },
    /// The workload has returned `true` from
    /// [`SafePoint::at_safe_point`](crate::lifecycle::SafePoint::at_safe_point);
    /// the substrate may now call [`Freeze::freeze`](crate::lifecycle::Freeze::freeze).
    SafePointReached {
        /// Workload that reached the safe point.
        workload_id: WorkloadId,
        /// Generation the source is currently executing under.
        source_generation: Generation,
    },
    /// A [`ContinuityEnvelope`](crate::envelope::ContinuityEnvelope) has been
    /// produced and sealed. The size is the canonical encoding length in
    /// bytes, useful for transport budgeting.
    SnapshotGenerated {
        /// Workload the snapshot belongs to.
        workload_id: WorkloadId,
        /// Generation the snapshot was taken at.
        source_generation: Generation,
        /// Size of the sealed envelope on the wire.
        envelope_bytes: usize,
    },
    /// The substrate has begun shipping the envelope to a destination.
    HandoffInitiated {
        /// Workload being handed off.
        workload_id: WorkloadId,
        /// Generation on the source at the time of handoff.
        source_generation: Generation,
        /// Opaque destination identifier — a URL, node id, or profile-defined
        /// address depending on transport.
        destination: String,
    },
    /// The destination substrate has accepted the envelope (integrity check
    /// passed, preflight cleared). The source is *not yet* fenced.
    DestinationAccepted {
        /// Workload whose envelope was accepted.
        workload_id: WorkloadId,
        /// Generation carried by the envelope.
        source_generation: Generation,
    },
    /// The source's authority to act as this workload has been revoked.
    /// After this event, any operation originating from
    /// [`fenced_at`](Self::SourceFenced::fenced_at) or older must be rejected.
    SourceFenced {
        /// Workload that was fenced.
        workload_id: WorkloadId,
        /// The generation at which the source lost authority.
        fenced_at: Generation,
    },
    /// The destination has taken over — the workload is now executing at
    /// [`activated_generation`](Self::DestinationActivated::activated_generation).
    DestinationActivated {
        /// Workload that resumed on the destination.
        workload_id: WorkloadId,
        /// New active generation (typically `source_generation.next()`).
        activated_generation: Generation,
    },
    /// A single resource was reattached at the destination, as directed by
    /// its [`Disposition`](crate::state::Disposition).
    ResourceRebound {
        /// Workload whose resource was rebound.
        workload_id: WorkloadId,
        /// The [`ResourceProfile`](crate::profile::ResourceProfile) name that
        /// handled the rebind.
        profile: String,
        /// Portable id of the resource, matching
        /// [`ResourceState::logical_id`](crate::state::ResourceState::logical_id).
        logical_id: String,
    },
    /// An effect whose source-side status was in-flight or indeterminate has
    /// been resolved by its resource profile.
    EffectReconciled {
        /// Workload whose effect was reconciled.
        workload_id: WorkloadId,
        /// Stable id of the reconciled effect, matching
        /// [`EffectState::operation_id`](crate::state::EffectState::operation_id).
        operation_id: String,
        /// The reconciled disposition of the effect.
        outcome: ReconciliationOutcome,
    },
    /// The destination refused the migration — a legitimate outcome that
    /// leaves the source in place, still holding the workload.
    MigrationRejected {
        /// Workload whose migration was refused.
        workload_id: WorkloadId,
        /// Generation the envelope carried.
        source_generation: Generation,
        /// Human-readable rejection reason for audit and diagnostics.
        reason: String,
    },
}

/// Resolution a [`ResourceProfile`](crate::profile::ResourceProfile) reaches
/// when reconciling an effect that was in-flight or indeterminate at freeze.
///
/// Reconciliation must land on one of these — silently assuming success or
/// failure without evidence is precisely what this crate exists to prevent.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReconciliationOutcome {
    /// The effect is known to have completed successfully.
    Succeeded,
    /// The effect is known to have failed. The workload's restore path must
    /// decide whether that failure is recoverable.
    Failed,
    /// The effect's outcome could not be determined even after reconciliation;
    /// the workload's restore path must decide whether to proceed.
    Indeterminate,
    /// A compensating action was issued to undo a partial effect and the
    /// resource is back to a consistent state.
    Compensated,
    /// The effect was intentionally dropped — either because the resource
    /// profile does not care or because the workload declared it disposable.
    Ignored,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_roundtrip_as_kebab_tagged_json() {
        let ev = ContinuityEvent::SourceFenced {
            workload_id: WorkloadId::new(),
            fenced_at: Generation::new(7),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("source-fenced"));
        let back: ContinuityEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(ev, back);
    }

    #[test]
    fn reconciliation_outcome_covers_indeterminate() {
        let ev = ContinuityEvent::EffectReconciled {
            workload_id: WorkloadId::new(),
            operation_id: "op-9481".into(),
            outcome: ReconciliationOutcome::Indeterminate,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("indeterminate"));
    }
}
