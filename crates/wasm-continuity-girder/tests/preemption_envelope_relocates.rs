//! Round-trip: a preemption envelope produced by
//! [`PreemptibleActorSupervisor::request_freeze`] must feed cleanly into
//! a fresh, "destination-side" `Substrate::restore` path — proving that
//! the envelope shape Task #85 designed for compatibility is genuinely
//! consumable by the same restore pipeline the cooperative
//! ([`GirderContinuity::relocate_with_continuity`]) freeze path targets.
//!
//! # Why `Substrate::restore` and not `GirderContinuity::relocate_with_continuity`
//!
//! `GirderContinuity::relocate_with_continuity` is a *source-side*
//! orchestrator — it drives the freeze itself and never takes a
//! caller-produced envelope as input. The natural destination-side
//! consumer for any envelope (cooperative or preemptive) is
//! [`Substrate::restore`], which is what a real destination substrate
//! runs when it receives an envelope over the wire. That is where the
//! round-trip must land, and where "envelope shape is compatible" is
//! actually testable.
//!
//! # Envelope round-trip covered here
//!
//! 1. Node 1: fresh [`Substrate`] + [`PreemptibleActorSupervisor`].
//! 2. Spawn a hand-authored core-module counter guest whose snapshot
//!    closure captures the current counter value via a shared
//!    `Arc<AtomicU32>` mutated by a host import the guest calls on
//!    every bump. This gives the envelope a real, verifiable payload
//!    (a positive counter) rather than the default marker JSON.
//! 3. Kick off `dispatch(ResumePolicy::ReturnEnvelope)` on a background
//!    thread; the guest loops forever, so the only exit is a preemption
//!    trap.
//! 4. Call `supervisor.request_freeze(name, 2s)` → envelope.
//! 5. `postcard`-encode + decode the envelope (this is the shape a real
//!    transport would move over the wire).
//! 6. Node 2: fresh [`Substrate`] with an empty [`ProfileRegistry`]
//!    (the envelope carries no resource_state under this MVP-shaped
//!    workload). Call `Substrate::restore(envelope, Generation::new(1),
//!    None)`.
//! 7. Assert:
//!    - restore succeeds
//!    - `activated_generation == source_generation + 1` (per §5.3 —
//!      the destination-side incarnation is fresh, one generation ahead)
//!    - The [`WorkloadId`] the destination re-derives from the same
//!      [`ActorName`] equals the envelope's `body.workload_id` — proving
//!      identity survives without any cross-runtime handoff
//!    - The envelope's `body.logical_state.bytes` decode back to the
//!      counter value the source's snapshot observed (state matches)
//!    - The destination-side audit trail records
//!      `HandoffInitiated`, `DestinationAccepted`, `DestinationActivated`
//!      — the full preflight+activate sequence fired on the envelope
//!      the preemption path produced.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use girder_core::ActorName;

use wasm_continuity::{
    ContinuityEnvelope, ContinuityEvent, Generation, ProfileRegistry,
};
use wasm_continuity_driver::{AuditSink, Substrate, VecAuditSink};
use wasm_continuity_fencing::FenceState;
use wasm_continuity_girder::{
    workload_id_for_actor, ActorSpawnConfig, PreemptibleActorSupervisor,
};
use wasm_continuity_girder::preempt::ExtraLinkerFn;
use wasm_continuity_preemption_wasmtime::{ResumePolicy, TerminationCause};

// A long-running counter guest with an outbound `env::commit(i32)`
// import that mirrors the in-memory counter into a host-side atomic
// after every bump. The snapshot closure reads the atomic — this is
// how we get a real, verifiable payload out of the preemption
// envelope without needing to reach into the actor's linear memory
// from outside its `Store`.
const COUNTER_WAT: &str = r#"
    (module
      (import "env" "commit" (func $commit (param i32)))
      (memory (export "mem") 1)
      (func $bump
        (local $v i32)
        (local.set $v
          (i32.add (i32.load (i32.const 0)) (i32.const 1)))
        (i32.store (i32.const 0) (local.get $v))
        (call $commit (local.get $v)))
      (func (export "handle")
        (loop $again
          (call $bump)
          (br $again))))
"#;

/// Encoding the source snapshot uses and the destination expects: a
/// little-endian `u32`. Small enough to keep the envelope size on par
/// with Task #85's default-snapshot baseline (~202 bytes).
fn encode_counter(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn decode_counter(bytes: &[u8]) -> u32 {
    assert_eq!(
        bytes.len(),
        4,
        "counter snapshot must decode as 4-byte le u32; got {} bytes: {bytes:?}",
        bytes.len()
    );
    let mut buf = [0u8; 4];
    buf.copy_from_slice(bytes);
    u32::from_le_bytes(buf)
}

#[test]
#[allow(clippy::too_many_lines)]
fn preemption_envelope_relocates_to_a_fresh_substrate() {
    // ---------------------------------------------------------------
    // Node 1 — source substrate + supervisor.
    // ---------------------------------------------------------------
    let source_audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
    let source_audit_dyn: Arc<dyn AuditSink> = source_audit.clone();
    let source_substrate = Arc::new(
        Substrate::new(ProfileRegistry::new()).with_audit(source_audit_dyn),
    );

    let supervisor =
        PreemptibleActorSupervisor::new(source_substrate).expect("build supervisor");

    // Shared observability channel between the guest's `commit` import
    // and the snapshot closure — one bumps, the other reads.
    let observed_counter = Arc::new(AtomicU32::new(0));
    let counter_for_import = observed_counter.clone();
    let counter_for_snapshot = observed_counter.clone();

    let extra_linker: ExtraLinkerFn<()> = Box::new(move |linker| {
        linker
            .func_wrap(
                "env",
                "commit",
                move |_caller: wasmtime::Caller<
                    '_,
                    wasm_continuity_girder::SupervisedActorData<()>,
                >,
                      v: i32| {
                    // Wasm `i32` used as an unsigned counter — cast is
                    // deliberate.
                    #[allow(clippy::cast_sign_loss)]
                    counter_for_import.store(v as u32, Ordering::Release);
                },
            )
            .expect("bind env::commit import");
    });

    let snapshot = Box::new(move |_store: &mut wasmtime::Store<
        wasm_continuity_girder::SupervisedActorData<()>,
    >| {
        // Read the last value the guest committed. Bounded to a u32 so
        // the envelope stays a stable 4-byte payload.
        let v = counter_for_snapshot.load(Ordering::Acquire);
        encode_counter(v)
    });

    let raw_wasm = wat::parse_str(COUNTER_WAT).expect("parse counter WAT");

    let actor_name = ActorName::new("relocatable-counter-preempt");
    let slot = supervisor
        .spawn(
            actor_name.clone(),
            &raw_wasm,
            ActorSpawnConfig::<()> {
                handle_export: "handle".to_string(),
                user_data: (),
                snapshot,
                extra_linker: Some(extra_linker),
            },
        )
        .expect("spawn preemptible counter actor");

    // Sanity: the actor's identity is what we expect.
    assert_eq!(slot.name(), &actor_name);
    assert_eq!(slot.workload_id(), workload_id_for_actor(&actor_name));

    // Kick off the dispatch loop; the guest never returns voluntarily,
    // so only a preemption trap can exit it.
    let dispatch_join = slot.dispatch_in_background(ResumePolicy::ReturnEnvelope, None);

    // Let the guest tick enough times that the counter is decisively
    // non-zero — this is what makes "state matches" meaningful on the
    // destination assertion below.
    thread::sleep(Duration::from_millis(50));

    // External preemption.
    let envelope = supervisor
        .request_freeze(&actor_name, Duration::from_secs(2))
        .expect("request_freeze must return an envelope within 2s");

    // Snapshot integrity + shape sanity before we serialize.
    envelope
        .verify_integrity()
        .expect("envelope integrity must verify before transport");
    let expected_workload_id = workload_id_for_actor(&actor_name);
    assert_eq!(
        envelope.body.workload_id, expected_workload_id,
        "envelope workload_id must be the deterministic workload_id_for_actor(name)"
    );
    let source_generation = envelope.body.source_generation;
    assert_eq!(
        source_generation,
        Generation::new(1),
        "supervisor spawns actors under a Generation::new(1) fence"
    );

    // The frozen counter — this is what the destination MUST recover.
    let source_counter = decode_counter(&envelope.body.logical_state.bytes);
    assert!(
        source_counter > 0,
        "expected the guest to have bumped the counter at least once \
         before preemption; got {source_counter}"
    );

    // Envelope byte-count on the wire. We use the envelope's own
    // canonical JSON (the shape the integrity digest is computed
    // against) as the wire format — postcard cannot round-trip the
    // envelope because `CapabilityRequirement::claims` is a
    // `serde_json::Value` (postcard's data model rejects
    // `deserialize_any`). JSON is what a cross-runtime handoff would
    // use anyway, and it round-trips byte-for-byte through the
    // envelope's own canonical encoder. Also record the postcard
    // encode-only size for parity with the baseline preemption test
    // (Task #85 reports ~202 B).
    let wire_bytes = serde_json::to_vec(&envelope).expect("json encode envelope");
    let postcard_bytes =
        postcard::to_stdvec(&envelope).expect("postcard encode envelope");
    assert!(
        !wire_bytes.is_empty(),
        "encoded envelope must be non-empty"
    );
    eprintln!(
        "[preempt-relocate] source counter observed at freeze = {source_counter}; \
         envelope json wire size = {} bytes, postcard encode-only size = {} bytes",
        wire_bytes.len(),
        postcard_bytes.len(),
    );

    // Round-trip: decode on the "wire" side to prove this is a real
    // transportable payload, not a Rust-in-process reference dance.
    let received: ContinuityEnvelope =
        serde_json::from_slice(&wire_bytes).expect("json decode envelope on wire side");
    assert_eq!(
        received, envelope,
        "json round-trip must preserve the envelope byte-for-byte"
    );
    received
        .verify_integrity()
        .expect("received envelope integrity must still verify after wire round-trip");

    // Confirm the background dispatch terminated with Preempted before
    // we move on to the destination side — this is the "source
    // released" bookend for the round-trip.
    let outcome = dispatch_join
        .join()
        .expect("dispatch thread panicked")
        .expect("dispatch returned Err");
    match outcome.cause {
        TerminationCause::Preempted => {}
        other => panic!(
            "expected TerminationCause::Preempted from ReturnEnvelope dispatch, got {other:?}"
        ),
    }
    assert_eq!(
        outcome.envelopes.len(),
        1,
        "ReturnEnvelope preemption produces exactly one envelope"
    );

    // ---------------------------------------------------------------
    // Node 2 — fresh, isolated destination substrate. No profile
    // registry entries needed: this workload has no resource_state or
    // effect_state (the envelope's collections are empty). The
    // profile registry is only consulted for resources/effects.
    // ---------------------------------------------------------------
    let dest_audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
    let dest_audit_dyn: Arc<dyn AuditSink> = dest_audit.clone();
    let dest_substrate = Substrate::new(ProfileRegistry::new()).with_audit(dest_audit_dyn);

    // Restore the envelope into the destination substrate. Passing
    // `activated_fence = None` matches how a real destination-side
    // caller would drive things: build the fence AFTER the substrate
    // confirms it's willing to activate the envelope.
    let restore_outcome = dest_substrate
        .restore(&received, Generation::new(0), None)
        .expect("destination substrate must accept the preemption envelope");

    // §5.3: destination activates at source_generation + 1.
    let expected_activated = source_generation
        .next()
        .expect("source generation must have a successor");
    assert_eq!(
        restore_outcome.activated_generation, expected_activated,
        "destination-side activated_generation must be source_generation + 1"
    );
    assert!(
        restore_outcome.reconciliations.is_empty(),
        "empty effect_state → no reconciliations expected"
    );

    // Identity: the destination re-derives the SAME workload id from
    // the SAME actor name (this is the "no cross-runtime handoff for
    // identity" invariant — ActorName is the load-bearing constant).
    let dest_workload_id = workload_id_for_actor(&actor_name);
    assert_eq!(
        dest_workload_id, received.body.workload_id,
        "destination-derived workload id must match the envelope's"
    );

    // State: the counter the destination "sees" (envelope payload)
    // must be exactly what the source's snapshot committed. This is
    // the "logical state matches" round-trip assertion.
    let dest_counter = decode_counter(&received.body.logical_state.bytes);
    assert_eq!(
        dest_counter, source_counter,
        "destination-side counter must exactly match the source's frozen counter"
    );

    // No cross-workload contamination: the envelope carries this
    // actor's workload id, not the default WorkloadId::new().
    assert_ne!(
        received.body.workload_id,
        wasm_continuity::WorkloadId::new(),
        "envelope must not carry a placeholder / default workload id"
    );

    // ---------------------------------------------------------------
    // Audit trails — both source and destination sides.
    // ---------------------------------------------------------------
    let source_events: Vec<&'static str> = source_audit
        .events()
        .iter()
        .map(event_name)
        .collect();
    for expected in ["FreezeRequested", "SafePointReached", "SnapshotGenerated", "SourceFenced"] {
        assert!(
            source_events.contains(&expected),
            "source audit trail missing '{expected}'; got {source_events:?}"
        );
    }

    let dest_events: Vec<&'static str> = dest_audit
        .events()
        .iter()
        .map(event_name)
        .collect();
    for expected in ["HandoffInitiated", "DestinationAccepted", "DestinationActivated"] {
        assert!(
            dest_events.contains(&expected),
            "destination audit trail missing '{expected}'; got {dest_events:?}"
        );
    }
    // The destination must NOT record a rejection — the envelope is
    // valid and preflight+activate ran clean.
    assert!(
        !dest_events.contains(&"MigrationRejected"),
        "destination trail must not contain MigrationRejected; got {dest_events:?}"
    );

    // Source-side fence: ReturnEnvelope commits the fence to Fenced.
    // (This is racy — commit_fence happens *after* the envelope is
    // broadcast to the waiter — but the dispatch has joined by now,
    // so the commit has definitely landed.)
    match slot.fence().state() {
        FenceState::Fenced { .. } => {}
        other => panic!(
            "expected source fence Fenced after ReturnEnvelope preemption, got {other:?}"
        ),
    }

    eprintln!(
        "[preempt-relocate] SUCCESS — src_counter={source_counter}, \
         dst_counter={dest_counter}, json wire={} bytes, postcard={} bytes, activated={:?}",
        wire_bytes.len(),
        postcard_bytes.len(),
        restore_outcome.activated_generation
    );
}

/// Kept in a separate test to prove the round-trip does *not* accept
/// generation regression — if a destination substrate has already
/// advanced beyond `envelope.source_generation.next()`, the same
/// envelope path must fail preflight. This is the invariant that
/// stops a stale preemption envelope from clobbering an
/// already-relocated destination.
#[test]
fn preemption_envelope_rejects_generation_regression_on_destination() {
    let source_substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
    let supervisor =
        PreemptibleActorSupervisor::new(source_substrate).expect("build supervisor");

    // Trivial guest — default snapshot is fine here; we're testing
    // preflight rejection, not state fidelity.
    let raw_wasm = wat::parse_str(
        r#"
        (module
          (memory (export "mem") 1)
          (func $bump
            (i32.store
              (i32.const 0)
              (i32.add (i32.load (i32.const 0)) (i32.const 1))))
          (func (export "handle")
            (loop $again
              (call $bump)
              (br $again))))
    "#,
    )
    .expect("parse WAT");

    let actor_name = ActorName::new("regression-guard");
    let slot = supervisor
        .spawn(
            actor_name.clone(),
            &raw_wasm,
            ActorSpawnConfig::<()>::default(),
        )
        .expect("spawn");

    let dispatch_join = slot.dispatch_in_background(ResumePolicy::ReturnEnvelope, None);
    thread::sleep(Duration::from_millis(20));
    let envelope = supervisor
        .request_freeze(&actor_name, Duration::from_secs(2))
        .expect("request_freeze envelope");
    let _ = dispatch_join.join().expect("join").expect("dispatch ok");

    // Destination is already at generation N+1 (activated) — a fresh
    // envelope carrying source_generation N cannot re-activate it.
    let dest_substrate = Substrate::new(ProfileRegistry::new());
    let stale_destination_gen = envelope
        .body
        .source_generation
        .next()
        .expect("gen next")
        .next()
        .expect("gen next+1");
    let err = dest_substrate
        .restore(&envelope, stale_destination_gen, None)
        .expect_err("must reject generation regression");
    let msg = err.to_string();
    assert!(
        msg.contains("generation regression"),
        "expected generation regression error, got: {msg}"
    );
}

/// Map a [`ContinuityEvent`] to a short static string for the audit
/// containment assertions above. Keeps the assertion output compact
/// even when the underlying event enum grows new variants.
fn event_name(event: &ContinuityEvent) -> &'static str {
    match event {
        ContinuityEvent::FreezeRequested { .. } => "FreezeRequested",
        ContinuityEvent::SafePointReached { .. } => "SafePointReached",
        ContinuityEvent::SnapshotGenerated { .. } => "SnapshotGenerated",
        ContinuityEvent::SourceFenced { .. } => "SourceFenced",
        ContinuityEvent::HandoffInitiated { .. } => "HandoffInitiated",
        ContinuityEvent::DestinationAccepted { .. } => "DestinationAccepted",
        ContinuityEvent::DestinationActivated { .. } => "DestinationActivated",
        ContinuityEvent::ResourceRebound { .. } => "ResourceRebound",
        ContinuityEvent::EffectReconciled { .. } => "EffectReconciled",
        ContinuityEvent::MigrationRejected { .. } => "MigrationRejected",
        _ => "OtherContinuityEvent",
    }
}
