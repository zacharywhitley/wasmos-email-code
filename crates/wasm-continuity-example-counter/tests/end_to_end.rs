//! §22 end-to-end continuity proof.
//!
//! Two instances of the substrate composed against the same set of Phase 2
//! crates. The source runs a KV-backed counter; state moves through a
//! serialized [`ContinuityEnvelope`]; the destination reconstructs the
//! counter and observes equivalent logical behavior — including on the
//! indeterminate path, where the destination's reconciliation upgrades a
//! `pending` op the source could not confirm.

use std::sync::Arc;

use wasm_continuity::{
    ContinuityEnvelope, Generation, ProfileRegistry, ReconciliationOutcome, WorkloadId,
};
use wasm_continuity_driver::{FreezeRequest, Substrate, VecAuditSink};
use wasm_continuity_example_counter::{
    component_identity, Counter, CounterState, IncrementOutcome, SharedKvProfile, NAMESPACE,
};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME};
use wasm_continuity_kv_backend::KvFailurePoint;

/// Wire a fresh substrate + registry around an existing KV profile handle.
fn substrate_around(kv: &Arc<KvResourceProfile>) -> (Substrate, Arc<VecAuditSink>) {
    let mut registry = ProfileRegistry::new();
    registry.register(Box::new(SharedKvProfile::new(kv.clone())));
    let audit = Arc::new(VecAuditSink::new());
    let substrate = Substrate::new(registry).with_audit(audit.clone());
    (substrate, audit)
}

fn transport(envelope: &ContinuityEnvelope) -> ContinuityEnvelope {
    let bytes = serde_json::to_vec(envelope).expect("envelope serializes");
    serde_json::from_slice(&bytes).expect("envelope deserializes")
}

/// Happy path: 172 increments on the source, freeze, transport, restore on
/// a fresh substrate. Destination counter's value matches. No effects are
/// carried because nothing was left pending.
#[test]
fn location_a_state_172_moves_to_location_b_state_172() {
    // Source.
    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());
    let source_kv = Arc::new(KvResourceProfile::new());
    let mut counter = Counter::bootstrap(source_kv.clone(), source_fence.clone()).unwrap();
    for _ in 0..172 {
        assert!(matches!(
            counter.increment().unwrap(),
            IncrementOutcome::Committed
        ));
    }
    assert_eq!(counter.value(), 172);
    assert!(counter.pending().is_none());

    let (logical, effects) = counter.snapshot_for_freeze();
    assert!(effects.is_empty());

    let (source_substrate, _source_audit) = substrate_around(&source_kv);
    let (envelope, handle) = source_substrate
        .begin_freeze(
            FreezeRequest {
                workload_id,
                source_generation: Generation::zero(),
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: Some("test-happy-path".into()),
            },
            &source_fence,
        )
        .unwrap();

    // Simulate transport.
    let received = transport(&envelope);
    received.verify_integrity().unwrap();

    // Destination.
    let dest_kv = Arc::new(KvResourceProfile::new());
    let (dest_substrate, dest_audit) = substrate_around(&dest_kv);
    let outcome = dest_substrate
        .restore(&received, Generation::zero(), None)
        .unwrap();
    assert_eq!(outcome.activated_generation, Generation::new(1));
    assert!(outcome.reconciliations.is_empty());

    // Source commits the fence on ack — this is the ONLY point at which
    // it releases authority.
    source_substrate
        .commit_fence(handle, &source_fence)
        .unwrap();

    let state: CounterState =
        serde_json::from_slice(&received.body.logical_state.bytes).expect("counter state");
    let dest_fence = FenceGuard::new(workload_id, outcome.activated_generation);
    let counter = Counter::hydrate(state, dest_kv, dest_fence);
    assert_eq!(counter.value(), 172);
    assert!(counter.pending().is_none());

    // Audit shows the destination-side lifecycle events fired.
    let events = dest_audit.events();
    assert!(events.iter().any(|e| matches!(
        e,
        wasm_continuity::ContinuityEvent::DestinationActivated { .. }
    )));
}

/// Indeterminate path: source freezes with an in-flight KV write whose ack
/// was lost. Destination's reconcile_effect consults the transported op
/// journal, upgrades the effect to Succeeded, and the workload's
/// apply_reconciliation advances the counter to reflect the write that
/// really did happen.
#[test]
fn indeterminate_op_reconciles_to_succeeded_and_advances_value() {
    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());
    let source_kv = Arc::new(KvResourceProfile::new());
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

    // Arm the store to commit-but-return-uncertain on the next apply.
    source_kv.inject_failure(KvFailurePoint::AfterCommitBeforeAck);
    assert!(matches!(
        counter.increment().unwrap(),
        IncrementOutcome::Uncertain
    ));
    assert_eq!(
        counter.value(),
        2,
        "local value must not advance on Uncertain"
    );
    let pending_before = counter.pending().cloned().expect("pending recorded");
    assert_eq!(pending_before.target_value, 3);

    let (logical, effects) = counter.snapshot_for_freeze();
    assert_eq!(
        effects.len(),
        1,
        "the indeterminate effect must be reported"
    );

    let (source_substrate, _) = substrate_around(&source_kv);
    let envelope = source_substrate
        .freeze_and_commit(
            FreezeRequest {
                workload_id,
                source_generation: Generation::zero(),
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: None,
            },
            &source_fence,
        )
        .unwrap();

    let received = transport(&envelope);

    // Destination with an empty store.
    let dest_kv = Arc::new(KvResourceProfile::new());
    let (dest_substrate, _dest_audit) = substrate_around(&dest_kv);
    let outcome = dest_substrate
        .restore(&received, Generation::zero(), None)
        .unwrap();

    assert_eq!(outcome.reconciliations.len(), 1);
    let (reconciled_op_id, reconciled_outcome) = &outcome.reconciliations[0];
    assert_eq!(reconciled_op_id, &pending_before.op_id);
    assert!(
        matches!(reconciled_outcome, ReconciliationOutcome::Succeeded),
        "destination journal knows the write committed"
    );

    // Reconstruct the workload and let it consume the reconciliation.
    let state: CounterState =
        serde_json::from_slice(&received.body.logical_state.bytes).expect("counter state");
    let dest_fence = FenceGuard::new(workload_id, outcome.activated_generation);
    let mut counter = Counter::hydrate(state, dest_kv, dest_fence);
    assert_eq!(counter.value(), 2);
    assert!(counter.pending().is_some());

    counter.apply_reconciliation(*reconciled_outcome);
    assert!(counter.pending().is_none());
    assert_eq!(
        counter.value(),
        3,
        "reconciliation must advance the counter"
    );
}

/// A workload that carries an indeterminate effect referencing an op the
/// destination store has never heard of. The store's `lookup_op` returns
/// `None`, which the profile maps to `Indeterminate`. The workload's
/// pending stays pending so a higher-level policy can decide next steps.
#[test]
fn unknown_op_at_destination_stays_indeterminate() {
    // Source: bootstrap only, so the store journal has just the boot op.
    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());
    let source_kv = Arc::new(KvResourceProfile::new());
    let mut counter = Counter::bootstrap(source_kv.clone(), source_fence.clone()).unwrap();
    assert!(matches!(
        counter.increment().unwrap(),
        IncrementOutcome::Committed
    ));

    // Hand-craft a snapshot that claims a pending op that never actually
    // reached the KV store — simulates a source that crashed *before* the
    // store even saw the write. This is not something increment() can
    // produce, but it is a shape the substrate must handle.
    let synthetic_state = CounterState {
        value: counter.value(),
        pending: Some(wasm_continuity_example_counter::PendingOp {
            op_id: "op-lost-in-transit".into(),
            target_value: counter.value() + 1,
        }),
    };
    // Rehydrate the counter around the synthetic state and take a freeze
    // snapshot from it.
    let mut counter = Counter::hydrate(synthetic_state, source_kv.clone(), source_fence.clone());
    let (logical, effects) = counter.snapshot_for_freeze();
    assert_eq!(effects.len(), 1);

    let (source_substrate, _) = substrate_around(&source_kv);
    let envelope = source_substrate
        .freeze_and_commit(
            FreezeRequest {
                workload_id,
                source_generation: Generation::zero(),
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: None,
            },
            &source_fence,
        )
        .unwrap();
    let received = transport(&envelope);

    let dest_kv = Arc::new(KvResourceProfile::new());
    let (dest_substrate, _) = substrate_around(&dest_kv);
    let outcome = dest_substrate
        .restore(&received, Generation::zero(), None)
        .unwrap();

    assert_eq!(outcome.reconciliations.len(), 1);
    assert!(matches!(
        outcome.reconciliations[0].1,
        ReconciliationOutcome::Indeterminate
    ));

    counter.apply_reconciliation(outcome.reconciliations[0].1);
    assert!(
        counter.pending().is_some(),
        "indeterminate must not silently drop the pending op"
    );
}
