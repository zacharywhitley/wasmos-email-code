//! End-to-end: prove that an external `request_graph_freeze` call
//! against a [`PreemptibleGraphCoordinator`] freezes every member of a
//! two-actor graph atomically — one graph envelope with one per-member
//! entry per actor, all delivered within a bounded latency.
//!
//! This is the graph analog of
//! `wasm-continuity-girder/tests/actor_preempted_by_external_request.rs`:
//! that test proves individual preemption; this one proves the
//! coordinator fans a single external signal out to N supervisors and
//! packages N per-actor envelopes into a single [`GraphEnvelope`]
//! atomically. The rollback test proves that if one member's
//! `request_freeze_deferred` fails (its actor never had a deferred
//! dispatch in flight), the whole freeze surfaces as
//! [`GraphPreemptionError::PartialFailure`] and every collected
//! member's fence is back to `Active` — the coordinator's atomic
//! rollback surface, tighter than the old
//! [`ResumePolicy::ThawInPlace`]-only guarantee.
//!
//! # Coordinator dispatch shape
//!
//! Both tests kick off `dispatch_deferred_in_background` on every
//! member. That's the coordinator-mode dispatch: on the first
//! yield trap, it hands `(envelope, FreezeHandle)` to the
//! coordinator's `request_freeze_deferred` waiter and terminates
//! WITHOUT touching the fence. The coordinator drives every fence
//! terminally (commit on happy path, abort on rollback), so the
//! atomic-rollback story does not depend on dispatch policy at all.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use girder_core::ActorName;
use wasm_continuity::ProfileRegistry;
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceState;
use wasm_continuity_girder::{
    workload_id_for_actor, ActorSpawnConfig, PreemptibleActorSupervisor,
};
use wasm_continuity_graph_girder::{
    GraphPreemptionError, PreemptibleGraphCoordinator,
};
use wasm_continuity_preemption_wasmtime::TerminationCause;

// Long-running guest: `handle` calls `bump` in an infinite loop.
// Yield injection fires at every function entry, so every iteration of
// the loop trips the yield handler — instantly observing an atomic
// freeze flag whenever it is raised.
const GUEST_WAT: &str = r#"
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
"#;

fn make_supervisor() -> Arc<PreemptibleActorSupervisor> {
    let substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
    Arc::new(PreemptibleActorSupervisor::new(substrate).expect("supervisor"))
}

/// Happy path: two actors, each on its own supervisor, both dispatching
/// under `dispatch_deferred_in_background`. A single
/// [`PreemptibleGraphCoordinator::request_graph_freeze`] must produce
/// a [`GraphEnvelope`] carrying exactly two per-member envelopes (one
/// per actor), all integrity-valid + integrity_digest verifiable, all
/// carrying the correct per-actor workload id, and both fences
/// terminally `Fenced`.
#[test]
fn coordinated_freeze_produces_graph_envelope_covering_every_member() {
    let started = Instant::now();

    let sup_a = make_supervisor();
    let sup_b = make_supervisor();

    let raw_wasm = wat::parse_str(GUEST_WAT).expect("parse WAT");

    let a_name = ActorName::new("graph-a");
    let b_name = ActorName::new("graph-b");
    let slot_a = sup_a
        .spawn(a_name.clone(), &raw_wasm, ActorSpawnConfig::<()>::default())
        .expect("spawn a");
    let slot_b = sup_b
        .spawn(b_name.clone(), &raw_wasm, ActorSpawnConfig::<()>::default())
        .expect("spawn b");

    // Kick off both dispatches in the background under the deferred
    // dispatch shape. Each will terminate after its first preemption
    // hand-off; the coordinator drives the fence terminally.
    let join_a = slot_a.dispatch_deferred_in_background(None);
    let join_b = slot_b.dispatch_deferred_in_background(None);

    // Give both guests time to enter their loop.
    thread::sleep(Duration::from_millis(50));

    // Compose the coordinator and issue one coordinated freeze.
    let mut coord = PreemptibleGraphCoordinator::new("shared-service");
    coord.add_member(sup_a.clone(), a_name.clone());
    coord.add_member(sup_b.clone(), b_name.clone());

    let outcome = coord
        .request_graph_freeze(Duration::from_secs(2))
        .expect("graph freeze succeeds");

    // Load-bearing assertions.
    assert_eq!(outcome.graph_id, "shared-service");
    assert_eq!(outcome.envelope.graph_id, "shared-service");
    assert_eq!(
        outcome.envelope.members.len(),
        2,
        "one graph-envelope member per registered actor"
    );
    // Order preserved.
    assert_eq!(outcome.envelope.members[0].actor, a_name);
    assert_eq!(outcome.envelope.members[1].actor, b_name);
    // Each per-member envelope must verify and carry its actor's
    // workload id.
    for member in &outcome.envelope.members {
        member
            .envelope
            .verify_integrity()
            .expect("per-member envelope integrity must verify");
        assert_eq!(
            member.envelope.body.workload_id,
            workload_id_for_actor(&member.actor),
            "per-member envelope workload_id must match workload_id_for_actor(name)"
        );
    }
    // Graph-level integrity_digest must verify.
    outcome
        .envelope
        .verify_integrity()
        .expect("graph-envelope integrity_digest must verify");
    // Freeze latencies recorded, one per member, all bounded.
    assert!(outcome.freeze_latencies.contains_key(&a_name));
    assert!(outcome.freeze_latencies.contains_key(&b_name));
    for latency in outcome.freeze_latencies.values() {
        assert!(
            *latency < Duration::from_millis(500),
            "per-member freeze latency should be well under 500ms: {latency:?}"
        );
    }
    assert!(
        outcome.total_wall_clock < Duration::from_secs(1),
        "coordinator wall-clock should be well under 1s: {:?}",
        outcome.total_wall_clock,
    );

    // Both dispatches join with Preempted — deferred dispatch always
    // terminates after handing off its capture.
    let out_a = join_a
        .join()
        .expect("dispatch a thread panicked")
        .expect("dispatch a returned Err");
    let out_b = join_b
        .join()
        .expect("dispatch b thread panicked")
        .expect("dispatch b returned Err");
    match out_a.cause {
        TerminationCause::Preempted => {}
        other => panic!("expected Preempted for a, got {other:?}"),
    }
    match out_b.cause {
        TerminationCause::Preempted => {}
        other => panic!("expected Preempted for b, got {other:?}"),
    }
    assert_eq!(out_a.envelopes.len(), 1, "one envelope handed off by dispatch a");
    assert_eq!(out_b.envelopes.len(), 1, "one envelope handed off by dispatch b");

    // Coordinator committed every fence: both actors land at Fenced.
    assert!(
        matches!(slot_a.fence().state(), FenceState::Fenced { .. }),
        "actor a fence should be Fenced after coordinator commit"
    );
    assert!(
        matches!(slot_b.fence().state(), FenceState::Fenced { .. }),
        "actor b fence should be Fenced after coordinator commit"
    );

    eprintln!(
        "[coord-preempt-e2e] SUCCESS in {:?}: {} graph members, wall_clock={:?}",
        started.elapsed(),
        outcome.envelope.members.len(),
        outcome.total_wall_clock,
    );
}

/// Rollback path: one actor has a deferred dispatch in flight (would
/// produce a capture cleanly on its own); the other actor's supervisor
/// knows about the actor but no deferred dispatch is running, so its
/// `request_freeze_deferred` times out. The coordinator returns
/// [`GraphPreemptionError::PartialFailure`], having ABORTED the
/// successful capture — so the running actor's fence is back to
/// `Active` regardless of dispatch policy (the old
/// [`ResumePolicy::ThawInPlace`]-only rollback guarantee).
#[test]
fn one_member_fails_rolls_back_every_captured_fence_to_active() {
    let sup_ok = make_supervisor();
    let sup_stuck = make_supervisor();

    let wasm = wat::parse_str(GUEST_WAT).expect("parse WAT");

    let ok_name = ActorName::new("running");
    let stuck_name = ActorName::new("idle");
    let slot_ok = sup_ok
        .spawn(ok_name.clone(), &wasm, ActorSpawnConfig::<()>::default())
        .expect("spawn running");
    // Spawn idle so it's a known actor — but never dispatch it. Its
    // request_freeze_deferred registers the waiter and times out.
    let slot_stuck = sup_stuck
        .spawn(
            stuck_name.clone(),
            &wasm,
            ActorSpawnConfig::<()>::default(),
        )
        .expect("spawn idle");

    // Dispatch only the "ok" actor under deferred so it produces a
    // capture cleanly.
    let join_ok = slot_ok.dispatch_deferred_in_background(None);

    thread::sleep(Duration::from_millis(50));

    let mut coord = PreemptibleGraphCoordinator::new("rollback-test");
    coord.add_member(sup_ok.clone(), ok_name.clone());
    coord.add_member(sup_stuck.clone(), stuck_name.clone());

    // Timeout short enough to fail the idle member quickly.
    let err = coord
        .request_graph_freeze(Duration::from_millis(200))
        .expect_err("must partial-fail");
    match err {
        GraphPreemptionError::PartialFailure {
            graph_id,
            successes,
            failures,
        } => {
            assert_eq!(graph_id, "rollback-test");
            assert_eq!(successes.len(), 1);
            assert_eq!(successes[0], ok_name);
            assert_eq!(failures.len(), 1);
            assert_eq!(failures[0].0, stuck_name);
            assert!(
                failures[0].1.contains("no envelope produced")
                    || failures[0].1.contains("RequestTimeout"),
                "failure message should describe a request timeout: {}",
                failures[0].1
            );
        }
        other => panic!("expected PartialFailure, got {other:?}"),
    }

    // The successful actor's fence has been aborted back to Active by
    // the coordinator's rollback — proving atomic rollback across
    // the whole graph regardless of underlying dispatch policy. The
    // dispatch itself terminated with Preempted (deferred always
    // terminates after handoff), but the fence is back to Active so
    // a caller could re-dispatch.
    let out = join_ok
        .join()
        .expect("dispatch ok thread panicked")
        .expect("dispatch ok returned Err");
    match out.cause {
        TerminationCause::Preempted => {}
        other => panic!("expected Preempted, got {other:?}"),
    }
    assert!(
        matches!(slot_ok.fence().state(), FenceState::Active { .. }),
        "running actor's fence should be back to Active after coordinator's rollback"
    );
    // The stuck actor's fence never transitioned — it never dispatched,
    // so begin_freeze never ran, so the fence is still at its spawn-time
    // Active state.
    assert!(
        matches!(slot_stuck.fence().state(), FenceState::Active { .. }),
        "idle actor's fence should still be Active (never transitioned)"
    );
}
