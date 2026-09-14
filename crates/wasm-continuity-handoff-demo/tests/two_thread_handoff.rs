//! Phase 3 §3 + §8 proof.
//!
//! Two `Substrate`s each on their own thread, holding independent KV
//! stores and independent `FenceGuard`s, driving a real TCP handoff. Every
//! test asserts the substrate-level invariant plus a workload-level
//! consequence: after a successful handoff the source's counter is
//! genuinely fenced; after a rejected handoff it is genuinely still
//! authoritative.

use std::sync::Arc;

use wasm_continuity::{ContinuityEvent, Generation, ReconciliationOutcome};
use wasm_continuity_driver::FreezeRequest;
use wasm_continuity_example_counter::{
    component_identity, Counter, IncrementError, IncrementOutcome, NAMESPACE,
};
use wasm_continuity_fencing::{FenceError, FenceState};
use wasm_continuity_handoff_demo::{
    spawn_destination, substrate_around, DestinationStrategy, WorkloadCoordinates,
};
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME};
use wasm_continuity_kv_backend::KvFailurePoint;
use wasm_continuity_transport::{EnvelopeChannel, HandoffAck, TcpTransport};

/// Happy path: source increments 172 times, freezes, source-handoffs over
/// TCP; destination restores. Then the source's guard is committed to
/// Fenced and every further mutation attempt returns `FenceError::Fenced`.
/// The destination's counter reads 172. §8 satisfied end-to-end.
#[test]
fn happy_handoff_fences_source_and_activates_destination() {
    let coords = WorkloadCoordinates::fresh();

    // Source setup.
    let source_kv = Arc::new(KvResourceProfile::new());
    let source_fence =
        wasm_continuity_fencing::FenceGuard::new(coords.workload_id, coords.source_generation);
    let mut counter = Counter::bootstrap(source_kv.clone(), source_fence.clone()).unwrap();
    for _ in 0..172 {
        assert!(matches!(
            counter.increment().unwrap(),
            IncrementOutcome::Committed
        ));
    }
    assert_eq!(counter.value(), 172);

    // Destination thread — spawned first so it is listening when the
    // source connects. Ownership of dest_kv is retained here so the test
    // can inspect the destination-side counter after the join.
    let dest_kv = Arc::new(KvResourceProfile::new());
    let (dest_handle, port_rx) = spawn_destination(
        dest_kv.clone(),
        coords.source_generation,
        DestinationStrategy::Accept,
    );
    let port = port_rx.recv().expect("destination port");

    // Source: snapshot then hand the fence to begin_freeze — the driver
    // now owns the Active → Quiescing transition.
    let (logical, effects) = counter.snapshot_for_freeze();
    assert!(effects.is_empty());
    let (source_substrate, source_audit) = substrate_around(&source_kv);
    let (envelope, freeze_handle) = source_substrate
        .begin_freeze(
            FreezeRequest {
                workload_id: coords.workload_id,
                source_generation: coords.source_generation,
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: Some("happy-handoff".into()),
            },
            &source_fence,
        )
        .expect("begin_freeze");

    let mut source_channel = TcpTransport::connect(("127.0.0.1", port)).expect("source connect");
    let ack = source_channel
        .source_handoff(&envelope)
        .expect("source_handoff transport");

    // Destination acked Activated at generation 1.
    match &ack {
        HandoffAck::Activated {
            activated_generation,
        } => assert_eq!(*activated_generation, Generation::new(1)),
        HandoffAck::Rejected { reason } => panic!("expected Activated, got Rejected: {reason}"),
    }

    // §8: on ack receipt the source commits its fence via the driver —
    // the ONLY point at which the source may release authority. The
    // driver also emits SourceFenced now that it drives the transition.
    source_substrate
        .commit_fence(freeze_handle, &source_fence)
        .expect("commit fence on ack");
    assert!(matches!(source_fence.state(), FenceState::Fenced { .. }));

    // Every subsequent mutation on the source counter must fail with
    // FenceError::Fenced. This is the workload-observable consequence of
    // the fence.
    let err = counter.increment().unwrap_err();
    assert!(
        matches!(err, IncrementError::Fence(FenceError::Fenced { .. })),
        "post-fence increment must return Fenced, got {err:?}"
    );

    // Destination side.
    let dest = dest_handle.join().expect("destination thread joined");
    assert!(matches!(
        dest.transport_result,
        Ok(HandoffAck::Activated { .. })
    ));
    let dest_state = dest.restored_state.expect("destination restored a state");
    assert_eq!(dest_state.value, 172);
    assert!(dest_state.pending.is_none());
    assert!(dest.reconciliations.is_empty());
    assert!(dest
        .events
        .iter()
        .any(|e| matches!(e, ContinuityEvent::DestinationActivated { .. })));

    // And on the source, verify the driver-emitted lifecycle events now
    // include SourceFenced, which is fired from commit_fence rather than
    // as a placeholder inside begin_freeze.
    let source_events = source_audit.events();
    assert!(source_events
        .iter()
        .any(|e| matches!(e, ContinuityEvent::FreezeRequested { .. })));
    assert!(source_events
        .iter()
        .any(|e| matches!(e, ContinuityEvent::SourceFenced { .. })));
}

/// Rejected handoff: destination refuses. Source's fence returns
/// Quiescing → Active via `resume`, and the source counter can be
/// incremented normally afterwards. §24 "failed migration before commit
/// must leave the source in a well-defined recoverable state".
#[test]
fn rejected_handoff_leaves_source_active_and_free_to_mutate() {
    let coords = WorkloadCoordinates::fresh();
    let source_kv = Arc::new(KvResourceProfile::new());
    let source_fence =
        wasm_continuity_fencing::FenceGuard::new(coords.workload_id, coords.source_generation);
    let mut counter = Counter::bootstrap(source_kv.clone(), source_fence.clone()).unwrap();
    assert!(matches!(
        counter.increment().unwrap(),
        IncrementOutcome::Committed
    ));
    assert_eq!(counter.value(), 1);

    let dest_kv = Arc::new(KvResourceProfile::new());
    let (dest_handle, port_rx) = spawn_destination(
        dest_kv,
        coords.source_generation,
        DestinationStrategy::Refuse("preflight-simulated-refusal".into()),
    );
    let port = port_rx.recv().expect("destination port");

    let (logical, effects) = counter.snapshot_for_freeze();
    let (source_substrate, _) = substrate_around(&source_kv);
    let (envelope, freeze_handle) = source_substrate
        .begin_freeze(
            FreezeRequest {
                workload_id: coords.workload_id,
                source_generation: coords.source_generation,
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: None,
            },
            &source_fence,
        )
        .expect("begin_freeze");

    let mut source_channel = TcpTransport::connect(("127.0.0.1", port)).expect("source connect");
    let ack = source_channel
        .source_handoff(&envelope)
        .expect("source_handoff transport");
    let reject_reason = match &ack {
        HandoffAck::Rejected { reason } => {
            assert!(reason.contains("preflight-simulated-refusal"));
            reason.clone()
        }
        HandoffAck::Activated { .. } => panic!("expected Rejected, got Activated"),
    };

    // §24 recovery: driver rolls the fence back to Active on abort.
    source_substrate
        .abort_freeze(freeze_handle, &source_fence, reject_reason)
        .expect("abort_freeze on Rejected ack");
    assert!(matches!(source_fence.state(), FenceState::Active { .. }));

    // Workload keeps mutating with authority intact.
    assert!(matches!(
        counter.increment().unwrap(),
        IncrementOutcome::Committed
    ));
    assert_eq!(counter.value(), 2);

    let dest = dest_handle.join().expect("destination joined");
    assert!(matches!(
        dest.transport_result,
        Ok(HandoffAck::Rejected { .. })
    ));
    assert!(dest.restored_state.is_none());
}

/// The indeterminate path from Phase 2, but the envelope crosses a real
/// TCP socket rather than a serde_json round-trip. Proves the transport
/// layer preserves envelope integrity and the destination's reconciliation
/// still upgrades the pending op to Succeeded via the transported journal.
#[test]
fn indeterminate_op_reconciles_across_real_tcp_handoff() {
    let coords = WorkloadCoordinates::fresh();
    let source_kv = Arc::new(KvResourceProfile::new());
    let source_fence =
        wasm_continuity_fencing::FenceGuard::new(coords.workload_id, coords.source_generation);
    let mut counter = Counter::bootstrap(source_kv.clone(), source_fence.clone()).unwrap();
    assert!(matches!(
        counter.increment().unwrap(),
        IncrementOutcome::Committed
    ));
    assert!(matches!(
        counter.increment().unwrap(),
        IncrementOutcome::Committed
    ));
    assert_eq!(counter.value(), 2);

    // Arm the commit-but-return-uncertain failure.
    source_kv.inject_failure(KvFailurePoint::AfterCommitBeforeAck);
    assert!(matches!(
        counter.increment().unwrap(),
        IncrementOutcome::Uncertain
    ));
    assert_eq!(counter.value(), 2);
    let pending = counter.pending().cloned().expect("pending recorded");

    let dest_kv = Arc::new(KvResourceProfile::new());
    let (dest_handle, port_rx) = spawn_destination(
        dest_kv,
        coords.source_generation,
        DestinationStrategy::Accept,
    );
    let port = port_rx.recv().expect("destination port");

    let (logical, effects) = counter.snapshot_for_freeze();
    assert_eq!(effects.len(), 1);
    let (source_substrate, _) = substrate_around(&source_kv);
    let (envelope, freeze_handle) = source_substrate
        .begin_freeze(
            FreezeRequest {
                workload_id: coords.workload_id,
                source_generation: coords.source_generation,
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: None,
            },
            &source_fence,
        )
        .expect("begin_freeze");

    let mut source_channel = TcpTransport::connect(("127.0.0.1", port)).expect("source connect");
    let _ack = source_channel
        .source_handoff(&envelope)
        .expect("source_handoff transport");
    source_substrate
        .commit_fence(freeze_handle, &source_fence)
        .expect("commit fence on ack");

    let dest = dest_handle.join().expect("destination joined");
    let dest_state = dest.restored_state.expect("destination restored");
    assert_eq!(dest_state.value, 2);
    assert!(dest_state.pending.is_some());

    // The reconciliation across the wire — the whole Phase 2 semantic
    // played out over Phase 3's transport.
    assert_eq!(dest.reconciliations.len(), 1);
    let (reconciled_op, outcome) = &dest.reconciliations[0];
    assert_eq!(reconciled_op, &pending.op_id);
    assert!(
        matches!(outcome, ReconciliationOutcome::Succeeded),
        "destination journal upgraded the Uncertain source op to Succeeded"
    );
}
