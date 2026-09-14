//! Continuity demo — ladder step 1: single-process freeze/restore.
//!
//! Mounts a KV-backed counter on one substrate, increments it, freezes
//! it into a `ContinuityEnvelope`, serialises the envelope to canonical
//! JSON bytes, deserialises those bytes on a fresh substrate, verifies
//! the integrity digest, and reconstructs the counter — proving the
//! envelope is the only thing that had to cross the boundary.
//!
//! Both substrates live in the same process. The next ladder step
//! (`cross_process_freeze` + `cross_process_restore`) writes the
//! envelope to disk between two separate binaries.
//!
//! Run:
//!
//! ```text
//! cargo run -p wasm-continuity-example-counter \
//!   --example single_process_roundtrip
//! ```

use std::sync::Arc;

use wasm_continuity::{ContinuityEnvelope, Generation, ProfileRegistry, WorkloadId};
use wasm_continuity_driver::{FreezeRequest, Substrate, VecAuditSink};
use wasm_continuity_example_counter::{
    component_identity, Counter, CounterState, IncrementOutcome, SharedKvProfile, NAMESPACE,
};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME};

fn substrate_around(kv: &Arc<KvResourceProfile>) -> (Substrate, Arc<VecAuditSink>) {
    let mut registry = ProfileRegistry::new();
    registry.register(Box::new(SharedKvProfile::new(kv.clone())));
    let audit = Arc::new(VecAuditSink::new());
    let substrate = Substrate::new(registry).with_audit(audit.clone());
    (substrate, audit)
}

fn main() {
    println!("== continuity demo — single-process freeze/restore ==");

    // ---- SOURCE ----
    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());
    let source_kv = Arc::new(KvResourceProfile::new());
    let mut counter =
        Counter::bootstrap(source_kv.clone(), source_fence.clone()).expect("bootstrap counter");
    for i in 1..=5 {
        match counter.increment().expect("increment") {
            IncrementOutcome::Committed => println!(
                "  source: increment #{i} committed -> value = {}",
                counter.value()
            ),
            other => panic!("unexpected outcome: {other:?}"),
        }
    }
    let source_value = counter.value();

    let (logical, effects) = counter.snapshot_for_freeze();
    let (source_substrate, _) = substrate_around(&source_kv);
    let (envelope, handle) = source_substrate
        .begin_freeze(
            FreezeRequest {
                workload_id,
                source_generation: Generation::zero(),
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: Some("demo-single-process".into()),
            },
            &source_fence,
        )
        .expect("begin_freeze");

    println!(
        "\n  frozen: workload={} generation={} component={}@{}",
        envelope.body.workload_id,
        envelope.body.source_generation,
        envelope.body.component.name,
        envelope.body.component.version,
    );

    // ---- SERIALIZE (canonical JSON) ----
    let bytes = serde_json::to_vec(&envelope).expect("envelope serializes");
    println!("  envelope serialised to {} JSON bytes", bytes.len());

    // ---- WIRE-CROSSING (simulated: bytes are the only thing that survives) ----
    let received: ContinuityEnvelope =
        serde_json::from_slice(&bytes).expect("envelope deserializes");
    received.verify_integrity().expect("integrity ok");
    println!("  integrity digest verified on destination side");

    // ---- DESTINATION ----
    let dest_kv = Arc::new(KvResourceProfile::new());
    let (dest_substrate, dest_audit) = substrate_around(&dest_kv);
    let outcome = dest_substrate
        .restore(&received, Generation::zero(), None)
        .expect("restore");
    println!(
        "  restore activated_generation = {} (source was {})",
        outcome.activated_generation, envelope.body.source_generation,
    );

    // ---- SOURCE COMMITS THE FENCE ----
    source_substrate
        .commit_fence(handle, &source_fence)
        .expect("commit_fence");

    // ---- REHYDRATE THE WORKLOAD ----
    let state: CounterState =
        serde_json::from_slice(&received.body.logical_state.bytes).expect("counter state");
    let dest_fence = FenceGuard::new(workload_id, outcome.activated_generation);
    let restored = Counter::hydrate(state, dest_kv, dest_fence);

    println!(
        "\n  destination counter value  = {} (source was {})",
        restored.value(),
        source_value,
    );
    assert_eq!(restored.value(), source_value);

    // Show a compact audit trail so the demo output is honest about what fired.
    let events = dest_audit.events();
    println!("  destination audit events   = {}", events.len());
    for ev in events {
        println!("    - {ev:?}");
    }

    println!("\nOK: envelope carried the session across two substrates.");
}
