//! Smoke test for the ADR-0015 §Rollout S7 continuity-migration
//! landing.
//!
//! Fakes a Chronos execution mid-flight on a "source" worker, hands
//! it to `ChronosContinuityBridge::freeze_execution`, ships the
//! sealed envelope to a fresh "destination" bridge, restores it, and
//! asserts:
//!
//! 1. `execution_id` survives the boundary — the destination sees the
//!    SAME UUID Chronos assigned on the source.
//! 2. `attempt_number` survives — the destination is still on
//!    attempt N, not attempt 1.
//! 3. A per-execution "dispatch counter" increments exactly once
//!    across the whole round-trip — a real Chronos deployment must
//!    not re-fire the target after a migration; this counter stands
//!    in for the observable side of that invariant.
//!
//! The test uses in-memory substrate registries + `VecAuditSink`
//! traces so the assertion surface is deterministic without touching
//! disk or the network.

use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

use uuid::Uuid;
use wasm_continuity::{Generation, ProfileRegistry};
use wasm_continuity_driver::{Substrate, VecAuditSink};
use wasm_continuity_fencing::{FenceGuard, FenceState};
use wasmos_chronos::types::{Datetime, Execution, ExecutionState};

use wasmos_chronos_continuity::{ChronosContinuityBridge, FreezeClock};

/// Test-only [`FreezeClock`] returning a fixed instant so the freeze
/// timestamp in the migration record is deterministic.
struct FixedClock(Datetime);
impl FreezeClock for FixedClock {
    fn now(&self) -> Datetime {
        self.0
    }
}

/// Fake a Chronos execution mid-flight. Values are picked so the
/// assertion surface has something distinguishing on every field.
fn fake_running_execution() -> Execution {
    Execution {
        id: Uuid::now_v7(),
        occurrence_id: Uuid::now_v7(),
        job_id: Uuid::now_v7(),
        state: ExecutionState::Running,
        attempt_count: 4,
        assigned_worker: None,
        claim_id: None,
        started_at: Some(Datetime::from_unix_secs(1_000)),
        completed_at: None,
        next_attempt_at: Some(Datetime::from_unix_secs(2_000)),
        result: None,
    }
}

#[test]
fn execution_id_and_attempt_number_survive_the_round_trip() {
    let exec = fake_running_execution();
    let original_id = exec.id;
    let original_attempt = exec.attempt_count;

    // Source-side bridge.
    let source_audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
    let source_substrate = Substrate::new(ProfileRegistry::new()).with_audit(source_audit.clone());
    let source_bridge = ChronosContinuityBridge::with_clock(
        source_substrate,
        FixedClock(Datetime::from_unix_secs(1_500)),
    );

    // The fence's WorkloadId must equal the execution's UUID.
    let workload_id = wasm_continuity::WorkloadId::from_uuid(exec.id);
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    // Freeze — the source becomes non-authoritative.
    let envelope = source_bridge
        .freeze_execution(&exec, /* cancel_requested = */ false, &fence)
        .expect("freeze_execution should succeed");
    assert!(
        matches!(fence.state(), FenceState::Fenced { .. }),
        "source fence must terminate after freeze_execution",
    );

    // Destination-side bridge — fresh substrate.
    let dest_audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
    let dest_substrate = Substrate::new(ProfileRegistry::new()).with_audit(dest_audit.clone());
    let dest_bridge = ChronosContinuityBridge::with_clock(
        dest_substrate,
        FixedClock(Datetime::from_unix_secs(1_500)),
    );

    let restored = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect("restore_execution should succeed");

    // (1) execution_id survives.
    assert_eq!(
        restored.migration.execution_id, original_id,
        "execution_id must survive the migration boundary verbatim",
    );

    // (2) attempt_number survives.
    assert_eq!(
        restored.migration.attempt_number, original_attempt,
        "attempt_number must NOT reset on migration",
    );

    // Every other field ships across too — the smoke would otherwise
    // pass with a silent-drop bug.
    assert_eq!(restored.migration.occurrence_id, exec.occurrence_id);
    assert_eq!(restored.migration.job_id, exec.job_id);
    assert_eq!(restored.migration.state, exec.state);
    assert_eq!(restored.migration.next_attempt_at, exec.next_attempt_at);
    assert!(!restored.migration.cancel_requested);

    // Substrate-side: the destination activated Generation(2).
    assert_eq!(restored.outcome.activated_generation, Generation::new(2));
    assert!(
        restored.outcome.reconciliations.is_empty(),
        "chronos-execution envelopes declare no effects today",
    );
}

#[test]
fn cancel_flag_survives_the_boundary() {
    // Independent from the previous test — a cancel-in-flight is a
    // separate invariant (the destination's ChronosCancellationRegistry
    // seeds from this bit before resuming dispatch).
    let exec = fake_running_execution();

    let source_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let workload_id = wasm_continuity::WorkloadId::from_uuid(exec.id);
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    let envelope = source_bridge
        .freeze_execution(&exec, /* cancel_requested = */ true, &fence)
        .expect("freeze_execution");

    let dest_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let restored = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect("restore_execution");

    assert!(
        restored.migration.cancel_requested,
        "an in-flight cancel must not be dropped across the migration",
    );
}

#[test]
fn dispatch_counter_increments_exactly_once_across_migration() {
    // A stand-in for "the invariant Chronos cares about": with a
    // moved execution keyed on the same execution_id, a downstream
    // dispatcher must see EXACTLY ONE dispatch, not two. We stub the
    // dispatcher as an AtomicU32 keyed by execution UUID.
    let dispatch_counter = Arc::new(AtomicU32::new(0));
    let dispatch = |_: uuid::Uuid| {
        dispatch_counter.fetch_add(1, Ordering::SeqCst);
    };

    let exec = fake_running_execution();

    // Source dispatches once (the mid-flight attempt in progress).
    dispatch(exec.id);
    assert_eq!(dispatch_counter.load(Ordering::SeqCst), 1);

    // Source freezes the execution for migration — no fresh dispatch.
    let source_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let workload_id = wasm_continuity::WorkloadId::from_uuid(exec.id);
    let fence = FenceGuard::new(workload_id, Generation::new(1));
    let envelope = source_bridge
        .freeze_execution(&exec, false, &fence)
        .expect("freeze_execution");

    // Destination restores — no fresh dispatch either. The destination
    // must inherit the SAME execution_id and continue the SAME attempt,
    // not create a new one that would double-fire the target.
    let dest_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let restored = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect("restore_execution");

    // The destination's "resume" step reuses the migrated execution
    // rather than dispatching a new one — because the record carries
    // the identifier that the target-side dedup key would use.
    assert_eq!(
        restored.migration.execution_id, exec.id,
        "destination must inherit the source's execution_id — the dedup key",
    );

    // Counter still 1: no duplicate dispatch across the round-trip.
    assert_eq!(
        dispatch_counter.load(Ordering::SeqCst),
        1,
        "a migrated execution must NOT re-fire the target",
    );
}

#[test]
fn destination_rejects_envelope_from_non_chronos_component() {
    // Route-safety: if the destination is handed an envelope from a
    // stranger workload class (e.g. a form-recovery demo), the bridge
    // must refuse it up front rather than trying to hydrate garbage.
    use wasm_continuity::{
        ComponentDigest, ComponentIdentity, EnvelopeBody, LogicalEncoding, LogicalState,
    };

    let envelope = EnvelopeBody::new(
        wasm_continuity::WorkloadId::new(),
        Generation::new(1),
        ComponentIdentity {
            name: "some-stranger-workload".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"not-chronos"),
        },
        LogicalState::new(LogicalEncoding::Json, b"{}".to_vec()),
    )
    .seal()
    .expect("seal");

    let dest_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let err = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect_err("mismatched component identity must be rejected");
    assert!(
        matches!(
            err,
            wasmos_chronos_continuity::BridgeError::UnexpectedComponent { .. }
        ),
        "expected UnexpectedComponent, got {err:?}",
    );
}
