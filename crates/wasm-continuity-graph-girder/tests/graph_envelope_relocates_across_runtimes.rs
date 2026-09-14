//! Cross-runtime relocation of a graph envelope. This is the multi-actor
//! analog of `wasm-continuity-girder/tests/preemption_envelope_relocates.rs`:
//! a [`GraphEnvelope`] produced by
//! [`PreemptibleGraphCoordinator::request_graph_freeze`] on "node 1" must
//! hand off across a JSON wire and rehydrate every member atomically on
//! "node 2" via [`PreemptibleActorSupervisor::spawn_from_envelope`].
//!
//! # What this proves
//!
//! Task #93's coordinator produces a graph-level envelope by fanning
//! preemption out across N per-actor supervisors and packaging every
//! resulting per-member envelope + a graph-level integrity_digest into
//! one [`GraphEnvelope`]. Task #88 proved a *single*
//! [`ContinuityEnvelope`] can move to a fresh substrate; this test
//! proves the same round-trip works when the source-side unit is a
//! whole graph:
//!
//! 1. Source node: two preempt-supervised counter actors under two
//!    separate supervisors, both dispatching under
//!    `dispatch_deferred_in_background`.
//! 2. Coordinator issues a single `request_graph_freeze`; both actors
//!    are captured atomically, producing one [`GraphEnvelope`] carrying
//!    two [`GraphMemberSnapshot`]s (one per actor).
//! 3. Wire: encode the envelope as JSON (postcard cannot round-trip the
//!    inner `ContinuityEnvelope` because `CapabilityRequirement::claims`
//!    is `serde_json::Value` — the same constraint the single-actor
//!    round-trip test hit), send bytes to the "destination side".
//! 4. Destination node: two fresh supervisors on fresh substrates. The
//!    caller iterates `envelope.members` and calls `spawn_from_envelope`
//!    on each, wiring the same `env::init_bytes` / `env::commit` shape
//!    the single-actor test uses to observe the rehydrated counter.
//! 5. Assert per-member state, identity, and generation invariants, plus
//!    the graph-level integrity_digest.
//!
//! # Non-goals
//!
//! * No real network transport — in-process JSON round-trip is enough
//!   proof of "envelope is a self-contained hand-off unit".
//! * No cross-runtime *coordination* (distributed 2PC etc.); Task #93's
//!   coordinator is source-side only. This test only proves the
//!   envelope survives the trip and rehydrates faithfully.
//! * No live migration under load — the source actors are stopped by
//!   the coordinator's commit before the destination spawn happens.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use girder_core::ActorName;

use wasm_continuity::{EnvelopeError, Integrity, ProfileRegistry};
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceState;
use wasm_continuity_girder::preempt::{ExtraLinkerFn, SnapshotBytesFn};
use wasm_continuity_girder::{workload_id_for_actor, ActorSpawnConfig, PreemptibleActorSupervisor};
use wasm_continuity_graph_girder::{
    GraphEnvelope, GraphMemberSnapshot, PreemptibleGraphCoordinator,
};

// ---------------------------------------------------------------------------
// Guest shapes. Same pattern as `preemption_envelope_relocates.rs` +
// `preempt_supervisor_spawn_from_envelope.rs` — a counter that mirrors
// its value to a host atomic through `env::commit`, plus a destination
// bootstrap that reads init_bytes into the counter cell.
// ---------------------------------------------------------------------------
const SOURCE_COUNTER_WAT: &str = r#"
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

const DEST_COUNTER_WAT: &str = r#"
    (module
      (import "env" "init_bytes" (func $init_bytes (param i32 i32) (result i32)))
      (import "env" "commit" (func $commit (param i32)))
      (memory (export "mem") 1)
      (func $bootstrap
        (local $n i32)
        (local.set $n
          (call $init_bytes (i32.const 256) (i32.const 256)))
        (if (i32.ge_s (local.get $n) (i32.const 4))
          (then
            (i32.store (i32.const 0) (i32.load (i32.const 256)))
            (call $commit (i32.load (i32.const 0))))))
      (start $bootstrap)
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

fn encode_u32(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn decode_u32(bytes: &[u8]) -> u32 {
    assert!(
        bytes.len() >= 4,
        "counter payload must be >= 4 bytes; got {}",
        bytes.len()
    );
    let mut buf = [0u8; 4];
    buf.copy_from_slice(&bytes[..4]);
    u32::from_le_bytes(buf)
}

// ---------------------------------------------------------------------------
// Source-side helpers: spawn a preempt-supervised counter actor whose
// `env::commit` mirrors the current counter into a host atomic, and
// whose snapshot closure reads that atomic as an LE u32.
// ---------------------------------------------------------------------------
fn make_supervisor() -> Arc<PreemptibleActorSupervisor> {
    let substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
    Arc::new(PreemptibleActorSupervisor::new(substrate).expect("build supervisor"))
}

/// Bind a source-side counter actor on `sup` and return the
/// host-visible atomic that mirrors the guest's counter.
fn spawn_source_counter(
    sup: &Arc<PreemptibleActorSupervisor>,
    name: &ActorName,
    wasm: &[u8],
) -> Arc<AtomicU32> {
    let observed = Arc::new(AtomicU32::new(0));
    let for_import = observed.clone();
    let for_snapshot = observed.clone();

    // Written without naming `wasmtime` types so this test crate does
    // not need a new dev-dep — Rust infers the closure argument types
    // from the `ExtraLinkerFn<()>` / `SnapshotBytesFn<()>` aliases.
    let extra: ExtraLinkerFn<()> = Box::new(move |linker| {
        linker
            .func_wrap("env", "commit", move |v: i32| {
                #[allow(clippy::cast_sign_loss)]
                for_import.store(v as u32, Ordering::Release);
            })
            .expect("bind env::commit on source");
    });
    let snapshot: SnapshotBytesFn<()> =
        Box::new(move |_store| encode_u32(for_snapshot.load(Ordering::Acquire)));

    let slot = sup
        .spawn(
            name.clone(),
            wasm,
            ActorSpawnConfig::<()> {
                handle_export: "handle".to_string(),
                user_data: (),
                snapshot,
                extra_linker: Some(extra),
            },
        )
        .expect("spawn source counter");
    // Kick dispatch under deferred so the coordinator drives the fence.
    let _join = slot.dispatch_deferred_in_background(None);
    observed
}

/// Destination-side spawn helper. Binds an `env::commit` import that
/// mirrors the destination guest's bootstrap-observed counter into a
/// host atomic, and wires `spawn_from_envelope` so the supervisor binds
/// `env::init_bytes` from the envelope's `logical_state.bytes`.
fn spawn_destination_from_snapshot(
    sup: &Arc<PreemptibleActorSupervisor>,
    wasm: &[u8],
    member: &GraphMemberSnapshot,
) -> Arc<AtomicU32> {
    let observed = Arc::new(AtomicU32::new(0));
    let for_import = observed.clone();
    let extra: ExtraLinkerFn<()> = Box::new(move |linker| {
        linker
            .func_wrap("env", "commit", move |v: i32| {
                #[allow(clippy::cast_sign_loss)]
                for_import.store(v as u32, Ordering::Release);
            })
            .expect("bind env::commit on destination");
    });

    let _slot = sup
        .spawn_from_envelope(
            member.actor.clone(),
            wasm,
            &member.envelope,
            ActorSpawnConfig::<()> {
                handle_export: "handle".to_string(),
                user_data: (),
                snapshot: ActorSpawnConfig::<()>::default_snapshot(),
                extra_linker: Some(extra),
            },
        )
        .expect("destination spawn_from_envelope");
    observed
}

// ---------------------------------------------------------------------------
// Test #1 — happy path: two actors, one coordinator, one wire round-trip,
// two rehydrated actors on a fresh node.
// ---------------------------------------------------------------------------

#[test]
#[allow(clippy::too_many_lines)]
fn graph_envelope_relocates_two_actors_across_runtimes() {
    // -----------------------------------------------------------------
    // Node 1 — source. Two supervisors, two actors, one coordinator.
    // -----------------------------------------------------------------
    let src_wasm = wat::parse_str(SOURCE_COUNTER_WAT).expect("parse source WAT");

    let sup_a = make_supervisor();
    let sup_b = make_supervisor();

    let a_name = ActorName::new("relocate-graph-a");
    let b_name = ActorName::new("relocate-graph-b");

    let src_counter_a = spawn_source_counter(&sup_a, &a_name, &src_wasm);
    let src_counter_b = spawn_source_counter(&sup_b, &b_name, &src_wasm);

    // Let both guests tick decisively. Different amounts so the two
    // members' counters differ — makes the destination-side "state
    // matches per member" assertion unambiguous (not accidentally
    // matching because both happen to be at the same value).
    thread::sleep(Duration::from_millis(30));
    // No direct rate control — both guests loop at the same yield rate.
    // But they have not been running for exactly the same number of
    // cycles; the assertion below only checks src == dst per member,
    // not that A != B.

    let mut coord = PreemptibleGraphCoordinator::new("relocate-graph");
    coord.add_member(sup_a.clone(), a_name.clone());
    coord.add_member(sup_b.clone(), b_name.clone());

    let outcome = coord
        .request_graph_freeze(Duration::from_secs(2))
        .expect("graph freeze succeeds");

    // -----------------------------------------------------------------
    // Source-side sanity: envelope shape + integrity + generation.
    // -----------------------------------------------------------------
    assert_eq!(outcome.graph_id, "relocate-graph");
    assert_eq!(outcome.envelope.members.len(), 2);
    assert_eq!(outcome.envelope.members[0].actor, a_name);
    assert_eq!(outcome.envelope.members[1].actor, b_name);
    outcome
        .envelope
        .verify_integrity()
        .expect("source graph envelope must verify");
    for member in &outcome.envelope.members {
        member
            .envelope
            .verify_integrity()
            .expect("per-member envelope must verify");
        assert_eq!(
            member.envelope.body.workload_id,
            workload_id_for_actor(&member.actor),
            "per-member workload_id must match workload_id_for_actor(name)"
        );
    }

    let source_counter_a = src_counter_a.load(Ordering::Acquire);
    let source_counter_b = src_counter_b.load(Ordering::Acquire);
    assert!(
        source_counter_a > 0,
        "guest A must have bumped at least once"
    );
    assert!(
        source_counter_b > 0,
        "guest B must have bumped at least once"
    );
    // The frozen envelope bytes must decode to the same value the host
    // atomic observed — proves the snapshot closure fired at freeze.
    assert_eq!(
        decode_u32(
            &outcome.envelope.members[0]
                .envelope
                .body
                .logical_state
                .bytes
        ),
        source_counter_a,
    );
    assert_eq!(
        decode_u32(
            &outcome.envelope.members[1]
                .envelope
                .body
                .logical_state
                .bytes
        ),
        source_counter_b,
    );

    let source_gen_a = outcome.envelope.members[0].envelope.body.source_generation;
    let source_gen_b = outcome.envelope.members[1].envelope.body.source_generation;

    // -----------------------------------------------------------------
    // Wire: JSON round-trip. The destination sees only the bytes.
    // `GraphEnvelope` derives Serialize/Deserialize natively (with a
    // small serde helper for `ActorName`, whose upstream type is
    // deliberately serde-free); no wrapper struct needed.
    // -----------------------------------------------------------------
    let bytes = serde_json::to_vec(&outcome.envelope).expect("json encode graph envelope");
    let per_member_bytes: Vec<usize> = outcome
        .envelope
        .members
        .iter()
        .map(|m| serde_json::to_vec(&m.envelope).map_or(0, |v| v.len()))
        .collect();
    eprintln!(
        "[graph-envelope-reloc] graph envelope JSON size = {} bytes; \
         per-member envelope sizes (JSON) = {:?}",
        bytes.len(),
        per_member_bytes,
    );
    assert!(!bytes.is_empty(), "wire bytes must be non-empty");

    let received: GraphEnvelope =
        serde_json::from_slice(&bytes).expect("json decode graph envelope");

    // Wire round-trip preserved the graph integrity_digest verbatim.
    assert_eq!(
        received.integrity_digest, outcome.envelope.integrity_digest,
        "wire round-trip must preserve integrity_digest byte-for-byte"
    );
    received
        .verify_integrity()
        .expect("received graph envelope must verify after wire round-trip");

    // -----------------------------------------------------------------
    // Node 2 — destination. Two fresh supervisors on fresh substrates.
    // The caller iterates `received.members` and calls
    // `spawn_from_envelope` on each. Any error → the whole graph
    // rehydration would be aborted (no partial state). We show the
    // successful all-or-nothing path here; the tampering test below
    // shows the abort-before-spawn shape.
    // -----------------------------------------------------------------
    let dest_wasm = wat::parse_str(DEST_COUNTER_WAT).expect("parse dest WAT");

    let dest_sup_a = make_supervisor();
    let dest_sup_b = make_supervisor();

    let dest_observed_a =
        spawn_destination_from_snapshot(&dest_sup_a, &dest_wasm, &received.members[0]);
    let dest_observed_b =
        spawn_destination_from_snapshot(&dest_sup_b, &dest_wasm, &received.members[1]);

    // The destination's bootstrap ran at instantiation, decoded the
    // counter from init_bytes, and mirrored it out via env.commit.
    let dest_counter_a = dest_observed_a.load(Ordering::Acquire);
    let dest_counter_b = dest_observed_b.load(Ordering::Acquire);

    // -----------------------------------------------------------------
    // Assertions.
    // -----------------------------------------------------------------
    // State matches source at freeze time — per member.
    assert_eq!(
        dest_counter_a, source_counter_a,
        "destination counter A must match source frozen counter A"
    );
    assert_eq!(
        dest_counter_b, source_counter_b,
        "destination counter B must match source frozen counter B"
    );

    // ActorNames preserved through the wire round-trip.
    assert_eq!(received.members[0].actor, a_name);
    assert_eq!(received.members[1].actor, b_name);

    // Workload id is deterministic from the actor name — same on both
    // sides ("fresh incarnation" for preempt-supervised actors means a
    // fresh fence + a fresh slot arc; the workload_id-per-name binding
    // is what carries identity across runtimes).
    let dest_slot_a = dest_sup_a.actor(&a_name).expect("dest slot a exists");
    let dest_slot_b = dest_sup_b.actor(&b_name).expect("dest slot b exists");
    assert_eq!(dest_slot_a.workload_id(), workload_id_for_actor(&a_name));
    assert_eq!(dest_slot_b.workload_id(), workload_id_for_actor(&b_name));

    // Fresh incarnation: on the destination the slot arcs are distinct
    // handles from anything on the source side (no shared state).
    // Source slots live only under `sup_a` / `sup_b`; the destination's
    // Arc<ActorSlot> is a different allocation entirely.
    let src_slot_a = sup_a.actor(&a_name).expect("src slot a exists");
    let src_slot_b = sup_b.actor(&b_name).expect("src slot b exists");
    assert!(
        !Arc::ptr_eq(&src_slot_a, &dest_slot_a),
        "destination slot A must be a freshly-minted incarnation, not the source's Arc"
    );
    assert!(
        !Arc::ptr_eq(&src_slot_b, &dest_slot_b),
        "destination slot B must be a freshly-minted incarnation, not the source's Arc"
    );

    // Per §5.3: destination activates at source_generation + 1.
    let expected_activated_a = source_gen_a.next().expect("gen next A");
    let expected_activated_b = source_gen_b.next().expect("gen next B");
    match dest_slot_a.fence().state() {
        FenceState::Active { generation } => assert_eq!(
            generation, expected_activated_a,
            "destination A activated_generation must equal source_generation + 1"
        ),
        other => panic!("expected destination A Active, got {other:?}"),
    }
    match dest_slot_b.fence().state() {
        FenceState::Active { generation } => assert_eq!(
            generation, expected_activated_b,
            "destination B activated_generation must equal source_generation + 1"
        ),
        other => panic!("expected destination B Active, got {other:?}"),
    }

    // Coordinator committed source-side fences to Fenced (happy path).
    match src_slot_a.fence().state() {
        FenceState::Fenced { .. } => {}
        other => panic!("expected source A Fenced after commit, got {other:?}"),
    }
    match src_slot_b.fence().state() {
        FenceState::Fenced { .. } => {}
        other => panic!("expected source B Fenced after commit, got {other:?}"),
    }

    eprintln!(
        "[graph-envelope-reloc] SUCCESS: src=({source_counter_a},{source_counter_b}) \
         dst=({dest_counter_a},{dest_counter_b}) graph_json={} bytes",
        bytes.len(),
    );
}

// ---------------------------------------------------------------------------
// Test #2 — tampering: one member's envelope integrity is flipped after
// wire receipt. The graph-level `integrity_digest` catches it, and the
// destination-side caller aborts BEFORE any `spawn_from_envelope`
// fires — proving atomic-or-nothing rehydration semantics.
// ---------------------------------------------------------------------------

#[test]
fn tampered_member_envelope_fails_graph_integrity_and_blocks_rehydration() {
    // Build the source-side graph exactly like test #1.
    let src_wasm = wat::parse_str(SOURCE_COUNTER_WAT).expect("parse source WAT");
    let sup_a = make_supervisor();
    let sup_b = make_supervisor();
    let a_name = ActorName::new("tamper-a");
    let b_name = ActorName::new("tamper-b");
    let _obs_a = spawn_source_counter(&sup_a, &a_name, &src_wasm);
    let _obs_b = spawn_source_counter(&sup_b, &b_name, &src_wasm);
    thread::sleep(Duration::from_millis(30));

    let mut coord = PreemptibleGraphCoordinator::new("tamper-graph");
    coord.add_member(sup_a.clone(), a_name.clone());
    coord.add_member(sup_b.clone(), b_name.clone());
    let outcome = coord
        .request_graph_freeze(Duration::from_secs(2))
        .expect("graph freeze succeeds");

    // Wire round-trip. Native serde on `GraphEnvelope`; no wrapper.
    let bytes = serde_json::to_vec(&outcome.envelope).expect("json encode");
    let mut received: GraphEnvelope = serde_json::from_slice(&bytes).expect("json decode");

    // Pristine envelope: fully valid.
    received
        .verify_integrity()
        .expect("received graph envelope must verify pre-tamper");

    // Tamper: flip one bit in member B's per-envelope integrity digest.
    // Because the graph digest is a BLAKE3 over the concatenation of
    // every member's `.integrity` bytes (in insertion order), any
    // single-bit change there is guaranteed to change the graph digest
    // — no birthday collisions to worry about at 32 bytes of BLAKE3.
    let original_member_b_integrity = received.members[1].envelope.integrity.clone();
    let Integrity::Blake3(mut b_digest) = received.members[1].envelope.integrity;
    b_digest[0] ^= 0xff;
    received.members[1].envelope.integrity = Integrity::Blake3(b_digest);

    // Graph-level integrity_digest catches the tampering.
    let err = received
        .verify_integrity()
        .expect_err("tampered graph envelope must fail verify_integrity");
    match err {
        EnvelopeError::IntegrityMismatch => {}
        other => panic!("expected IntegrityMismatch, got {other:?}"),
    }

    // Restore the member's integrity so we can also demonstrate the
    // simpler invariant: if the caller's rehydration helper checks
    // graph integrity FIRST, it will refuse to spawn any actor when
    // the check fails. We simulate that with a small helper below.
    received.members[1].envelope.integrity = original_member_b_integrity;
    received
        .verify_integrity()
        .expect("restoring integrity should re-validate the envelope");

    // Now tamper again and drive the rehydration helper.
    let Integrity::Blake3(mut b_digest2) = received.members[1].envelope.integrity;
    b_digest2[0] ^= 0xff;
    received.members[1].envelope.integrity = Integrity::Blake3(b_digest2);

    let dest_wasm = wat::parse_str(DEST_COUNTER_WAT).expect("parse dest WAT");
    let dest_sup_a = make_supervisor();
    let dest_sup_b = make_supervisor();

    let outcome = try_rehydrate_graph(
        &received,
        &[
            (dest_sup_a.clone(), &dest_wasm),
            (dest_sup_b.clone(), &dest_wasm),
        ],
    );

    match outcome {
        Err(GraphRehydrateError::GraphIntegrity(EnvelopeError::IntegrityMismatch)) => {}
        other => {
            panic!("expected GraphIntegrity(IntegrityMismatch) from rehydration; got {other:?}")
        }
    }
    // Atomic-or-nothing: neither destination supervisor spawned anything.
    assert!(
        dest_sup_a.actor(&a_name).is_none(),
        "destination A must NOT have spawned an actor when graph integrity failed"
    );
    assert!(
        dest_sup_b.actor(&b_name).is_none(),
        "destination B must NOT have spawned an actor when graph integrity failed"
    );

    // Coordinator committed the source fences before the wire hop —
    // the tampering is a destination-side problem and does not roll
    // the source back. This is the correct semantics: the coordinator
    // has no visibility into what happens on the destination.
    for slot_opt in [sup_a.actor(&a_name), sup_b.actor(&b_name)] {
        let slot = slot_opt.expect("source slot still registered after freeze");
        assert!(
            matches!(slot.fence().state(), FenceState::Fenced { .. }),
            "source fence remains Fenced after tampering — commit already happened"
        );
    }
}

// ---------------------------------------------------------------------------
// Destination-side helper. Not part of the coordinator's public API —
// this is a test-local composition that shows the atomic-or-nothing
// rehydration pattern a real caller would use: verify the graph
// envelope FIRST, then spawn every member; only after every spawn
// succeeds do we consider the graph relocated.
//
// The task's stop-and-report notes this shape is fine as long as it
// composes cleanly on top of `spawn_from_envelope`. It does — every
// member is a `GraphMemberSnapshot { actor, envelope }` and
// `spawn_from_envelope(actor, wasm, envelope, config)` is a direct
// per-member call.
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum GraphRehydrateError {
    GraphIntegrity(EnvelopeError),
    #[allow(dead_code)] // reserved for the spawn-side failure surface
    Spawn(String),
}

/// Try to rehydrate a graph envelope onto N destination supervisors.
/// One destination supervisor per member, in insertion order. On any
/// error, returns before any spawn side-effect could leak.
fn try_rehydrate_graph(
    envelope: &GraphEnvelope,
    destinations: &[(Arc<PreemptibleActorSupervisor>, &[u8])],
) -> Result<Vec<Arc<AtomicU32>>, GraphRehydrateError> {
    // Step 1: graph-level integrity FIRST. Any tampering with member
    // ordering, identity, or per-member integrity is caught here.
    envelope
        .verify_integrity()
        .map_err(GraphRehydrateError::GraphIntegrity)?;

    // Step 2: per-member envelope integrity. Belt-and-suspenders — the
    // graph digest only checks the concatenated integrity bytes; the
    // per-member check re-runs `body.canonical_bytes()` against
    // `envelope.integrity`, which catches bytes-vs-integrity drift
    // inside a single member.
    for member in &envelope.members {
        member
            .envelope
            .verify_integrity()
            .map_err(GraphRehydrateError::GraphIntegrity)?;
    }

    // Step 3: atomic spawn. Only after every integrity check has
    // passed. We collect the destination-side observation atomics for
    // the caller to assert against.
    let mut spawned = Vec::with_capacity(envelope.members.len());
    for (member, (sup, wasm)) in envelope.members.iter().zip(destinations.iter()) {
        let observed = spawn_destination_from_snapshot(sup, wasm, member);
        spawned.push(observed);
    }
    Ok(spawned)
}
