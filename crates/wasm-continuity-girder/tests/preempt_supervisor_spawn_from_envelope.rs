//! Reverse-direction round-trip: an envelope produced by any freeze
//! path (preempt supervisor or cooperative-shape) rehydrates a fresh
//! preempt-supervised actor via
//! [`PreemptibleActorSupervisor::spawn_from_envelope`].
//!
//! Task #89 proved the *forward* direction — a preempt-produced
//! envelope can spawn a cooperative Girder actor. This test closes
//! the loop:
//!
//! * Test 1 ("preempt → preempt"): the same envelope, spawned into a
//!   FRESH `PreemptibleActorSupervisor` on a DIFFERENT substrate, boots
//!   an actor whose in-memory counter is exactly the source's frozen
//!   value. Proves the `spawn_from_envelope` bytes-hand-off round-trip.
//! * Test 2 ("cooperative-shape → preempt"): an envelope whose
//!   `body.logical_state.bytes` are the cooperative reference guest's
//!   own freeze-shape (`serde_json({"value":N})` — see
//!   `wasm-continuity-example-girder-counter::CounterState::freeze`)
//!   spawns a JSON-parsing preempt-supervised actor at the same
//!   counter value. Proves the envelope shape is bidirectionally
//!   interchangeable between the cooperative and preempt freeze
//!   pipelines.
//!
//! # Guest shape
//!
//! Two hand-authored core modules, since the source and destination
//! guests care about different host imports (source needs
//! `env::commit`, destination needs `env::init_bytes` bound by
//! `spawn_from_envelope`). Kept in-file for readability and to avoid
//! pulling in the reference guest's `cargo component` build.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use girder_core::ActorName;

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, ContinuityEnvelope, EnvelopeBody, Generation,
    LogicalEncoding, LogicalState, ProfileRegistry,
};
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceState;
use wasm_continuity_girder::preempt::ExtraLinkerFn;
use wasm_continuity_girder::{workload_id_for_actor, ActorSpawnConfig, PreemptibleActorSupervisor};
use wasm_continuity_preemption_wasmtime::{ResumePolicy, TerminationCause};

// ---------------------------------------------------------------------------
// Source-side WAT: a long-running counter that mirrors mem[0..4] to a
// host-side atomic via `env::commit(i32)`. Identical shape to the
// counter used in `preemption_envelope_relocates.rs` — chosen so the
// source produces a real, verifiable payload the round-trip destination
// can check against.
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

// ---------------------------------------------------------------------------
// Destination-side WAT for the "preempt → preempt" round-trip.
//
// Imports:
//   * `env.init_bytes(ptr, len) -> i32` — the supervisor-bound host
//     import `spawn_from_envelope` binds. Returns bytes-written on
//     first call, -1 subsequently.
//   * `env.commit(i32)` — mirrors the current counter to a host-side
//     atomic (same pattern as the source), so the test can assert the
//     rehydrated counter is exactly the source's frozen value.
//
// `(start $bootstrap)` runs at instantiation:
//   1. Call `env.init_bytes` into a scratch region at offset 256, length 256.
//   2. If we got at least 4 bytes, load a little-endian `u32` from
//      offset 256 into offset 0 (the counter cell).
//   3. Mirror the loaded value out via `env.commit` so the host can
//      observe the counter without touching the guest's memory.
//
// `handle` then loops just like the source, bumping the (now-hydrated)
// counter. The test freezes / joins BEFORE `handle` runs — the
// bootstrap-side mirror is the only value the assertion needs.
// ---------------------------------------------------------------------------
const DEST_LE_U32_COUNTER_WAT: &str = r#"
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

// ---------------------------------------------------------------------------
// Destination-side WAT for the "cooperative-shape → preempt" test.
//
// The cooperative reference guest's freeze payload is
// `serde_json({"value":N})` — plain UTF-8 with a small
// integer decoder. Rather than shipping a full JSON parser in WAT,
// this destination guest walks the JSON bytes looking for the ASCII
// digits between `":` and the closing `}`, decoded via
// `(digit - '0')` accumulation. Small, deterministic, matches the
// exact wire shape the reference guest emits.
//
// Imports mirror the LE-u32 destination: env.init_bytes to receive
// the bytes, env.commit to mirror the parsed value out.
// ---------------------------------------------------------------------------
const DEST_JSON_COUNTER_WAT: &str = r#"
    (module
      (import "env" "init_bytes" (func $init_bytes (param i32 i32) (result i32)))
      (import "env" "commit" (func $commit (param i32)))
      (memory (export "mem") 1)
      (func $bootstrap
        (local $n i32)
        (local $i i32)
        (local $acc i32)
        (local $b i32)
        (local $seen_digit i32)
        (local.set $n
          (call $init_bytes (i32.const 256) (i32.const 256)))
        (if (i32.lt_s (local.get $n) (i32.const 1))
          (then (return)))
        (local.set $i (i32.const 256))
        (local.set $acc (i32.const 0))
        (local.set $seen_digit (i32.const 0))
        (block $done
          (loop $scan
            (br_if $done
              (i32.ge_s (local.get $i)
                        (i32.add (i32.const 256) (local.get $n))))
            (local.set $b (i32.load8_u (local.get $i)))
            (if (i32.and
                  (i32.ge_u (local.get $b) (i32.const 48))
                  (i32.le_u (local.get $b) (i32.const 57)))
              (then
                (local.set $acc
                  (i32.add
                    (i32.mul (local.get $acc) (i32.const 10))
                    (i32.sub (local.get $b) (i32.const 48))))
                (local.set $seen_digit (i32.const 1)))
              (else
                (if (local.get $seen_digit)
                  (then (br $done)))))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br $scan)))
        (i32.store (i32.const 0) (local.get $acc))
        (call $commit (local.get $acc)))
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

/// LE u32 encoder/decoder used by test #1.
fn encode_u32(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

// ---------------------------------------------------------------------------
// Test #1 — preempt → preempt.
// ---------------------------------------------------------------------------

#[test]
#[allow(clippy::too_many_lines)]
fn spawn_from_envelope_rehydrates_counter_across_supervisors() {
    // Source: supervisor A on substrate A.
    let source_substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
    let source_supervisor =
        PreemptibleActorSupervisor::new(source_substrate).expect("source supervisor");

    let observed = Arc::new(AtomicU32::new(0));
    let for_import = observed.clone();
    let for_snapshot = observed.clone();

    let extra: ExtraLinkerFn<()> = Box::new(move |linker| {
        linker
            .func_wrap(
                "env",
                "commit",
                move |_caller: wasmtime::Caller<
                    '_,
                    wasm_continuity_girder::SupervisedActorData<()>,
                >,
                      v: i32| {
                    #[allow(clippy::cast_sign_loss)]
                    for_import.store(v as u32, Ordering::Release);
                },
            )
            .expect("bind env::commit on source");
    });
    let snapshot = Box::new(
        move |_store: &mut wasmtime::Store<wasm_continuity_girder::SupervisedActorData<()>>| {
            encode_u32(for_snapshot.load(Ordering::Acquire))
        },
    );

    let src_wasm = wat::parse_str(SOURCE_COUNTER_WAT).expect("parse source WAT");

    let actor_name = ActorName::new("preempt-round-trip-counter");
    let source_slot = source_supervisor
        .spawn(
            actor_name.clone(),
            &src_wasm,
            ActorSpawnConfig::<()> {
                handle_export: "handle".to_string(),
                user_data: (),
                snapshot,
                extra_linker: Some(extra),
            },
        )
        .expect("spawn source");

    let join = source_slot.dispatch_in_background(ResumePolicy::ReturnEnvelope, None);
    // Let the guest tick decisively.
    thread::sleep(Duration::from_millis(50));

    let envelope = source_supervisor
        .request_freeze(&actor_name, Duration::from_secs(2))
        .expect("source request_freeze");

    envelope
        .verify_integrity()
        .expect("source envelope integrity");
    let expected_workload_id = workload_id_for_actor(&actor_name);
    assert_eq!(envelope.body.workload_id, expected_workload_id);
    assert_eq!(
        envelope.body.source_generation,
        Generation::new(1),
        "source starts at Generation::new(1)"
    );

    // Extract the frozen counter directly (LE u32 of source snapshot).
    let mut buf = [0u8; 4];
    buf.copy_from_slice(&envelope.body.logical_state.bytes[..4]);
    let source_counter = u32::from_le_bytes(buf);
    assert!(
        source_counter > 0,
        "expected source to bump the counter before preemption; got {source_counter}"
    );

    // Confirm source dispatch terminated (Preempted).
    let out = join
        .join()
        .expect("source dispatch panicked")
        .expect("source dispatch Err");
    match out.cause {
        TerminationCause::Preempted => {}
        other => panic!("expected Preempted, got {other:?}"),
    }

    // Source-side fence went Fenced (ReturnEnvelope committed).
    match source_slot.fence().state() {
        FenceState::Fenced { .. } => {}
        other => panic!("expected source Fenced, got {other:?}"),
    }

    // Destination: supervisor B on substrate B, different substrate.
    let dest_substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
    let dest_supervisor =
        PreemptibleActorSupervisor::new(dest_substrate).expect("destination supervisor");

    let dest_observed = Arc::new(AtomicU32::new(0));
    let dest_for_import = dest_observed.clone();
    let dest_extra: ExtraLinkerFn<()> = Box::new(move |linker| {
        linker
            .func_wrap(
                "env",
                "commit",
                move |_caller: wasmtime::Caller<
                    '_,
                    wasm_continuity_girder::SupervisedActorData<()>,
                >,
                      v: i32| {
                    #[allow(clippy::cast_sign_loss)]
                    dest_for_import.store(v as u32, Ordering::Release);
                },
            )
            .expect("bind env::commit on destination");
    });

    let dest_wasm = wat::parse_str(DEST_LE_U32_COUNTER_WAT).expect("parse dest WAT");

    let dest_slot = dest_supervisor
        .spawn_from_envelope(
            actor_name.clone(),
            &dest_wasm,
            &envelope,
            ActorSpawnConfig::<()> {
                handle_export: "handle".to_string(),
                user_data: (),
                snapshot: ActorSpawnConfig::<()>::default_snapshot(),
                extra_linker: Some(dest_extra),
            },
        )
        .expect("spawn_from_envelope must succeed");

    // The destination's `(start)` function ran at instantiation and
    // mirrored the hydrated counter via env.commit. Assert it matches.
    let dest_counter = dest_observed.load(Ordering::Acquire);
    assert_eq!(
        dest_counter, source_counter,
        "destination counter must equal source's frozen value after spawn_from_envelope"
    );

    // Identity: same ActorName → same workload_id.
    assert_eq!(dest_slot.name(), &actor_name);
    assert_eq!(dest_slot.workload_id(), expected_workload_id);

    // Fence: destination starts at source_generation + 1 (§5.3).
    let expected_activated = envelope
        .body
        .source_generation
        .next()
        .expect("source generation has successor");
    match dest_slot.fence().state() {
        FenceState::Active { generation } => assert_eq!(
            generation, expected_activated,
            "destination fence must start Active at source_generation + 1"
        ),
        other => panic!("expected destination Active, got {other:?}"),
    }

    eprintln!(
        "[spawn-from-envelope] SUCCESS: source_counter={source_counter} \
         destination_counter={dest_counter} envelope_workload_id={expected_workload_id:?}"
    );
}

// ---------------------------------------------------------------------------
// Test #2 — cooperative-shape → preempt.
//
// Simulates a cooperative-produced envelope by manually constructing
// one whose `body.logical_state.bytes` are the cooperative reference
// guest's freeze shape (`serde_json({"value":N})`). This is the exact
// wire shape `wasm-continuity-example-girder-counter::LifecycleGuest::
// freeze` emits, and it is what a
// `GirderContinuity::relocate_with_continuity` freeze would package as
// `envelope.body.logical_state.bytes` on the source side.
//
// Feeding it into `spawn_from_envelope` (with a JSON-parsing WAT
// destination guest) proves the envelope shape is bidirectionally
// interchangeable between the cooperative and preempt pipelines — the
// same bytes work regardless of which side produced them.
// ---------------------------------------------------------------------------

#[test]
fn spawn_from_envelope_accepts_cooperative_shaped_envelope() {
    // The cooperative reference guest's freeze produces
    // `serde_json({"value":N})`. Build one with N=137 (arbitrary
    // non-zero) so the destination has something concrete to
    // rehydrate.
    let n: u32 = 137;
    let coop_bytes = format!(r#"{{"value":{n}}}"#).into_bytes();

    // Build an envelope with the cooperative shape. This mirrors what
    // `GirderContinuity::relocate_with_continuity` produces internally
    // via `Substrate::begin_freeze` — same fields, same encoding,
    // same seal path.
    let actor_name = ActorName::new("coop-shape-round-trip");
    let workload_id = workload_id_for_actor(&actor_name);
    let component = ComponentIdentity {
        name: "girder-actor".into(),
        version: "0.1.0".into(),
        digest: ComponentDigest::blake3_of(actor_name.0.as_bytes()),
    };
    let body = EnvelopeBody::new(
        workload_id,
        Generation::new(1),
        component,
        LogicalState::new(LogicalEncoding::Json, coop_bytes.clone()),
    );
    let envelope: ContinuityEnvelope = body.seal().expect("seal cooperative-shape envelope");
    envelope
        .verify_integrity()
        .expect("cooperative-shape envelope integrity");

    // Destination: preempt supervisor B, JSON-parsing WAT guest.
    let sub = Arc::new(Substrate::new(ProfileRegistry::new()));
    let sup = PreemptibleActorSupervisor::new(sub).expect("supervisor");

    let dest_observed = Arc::new(AtomicU32::new(0));
    let dest_for_import = dest_observed.clone();
    let dest_extra: ExtraLinkerFn<()> = Box::new(move |linker| {
        linker
            .func_wrap(
                "env",
                "commit",
                move |_caller: wasmtime::Caller<
                    '_,
                    wasm_continuity_girder::SupervisedActorData<()>,
                >,
                      v: i32| {
                    #[allow(clippy::cast_sign_loss)]
                    dest_for_import.store(v as u32, Ordering::Release);
                },
            )
            .expect("bind env::commit on destination");
    });

    let dest_wasm = wat::parse_str(DEST_JSON_COUNTER_WAT).expect("parse JSON WAT");

    let slot = sup
        .spawn_from_envelope(
            actor_name.clone(),
            &dest_wasm,
            &envelope,
            ActorSpawnConfig::<()> {
                handle_export: "handle".to_string(),
                user_data: (),
                snapshot: ActorSpawnConfig::<()>::default_snapshot(),
                extra_linker: Some(dest_extra),
            },
        )
        .expect("spawn_from_envelope must accept cooperative-shape envelope");

    // The bootstrap's JSON scanner parsed the value out and mirrored
    // it via env.commit. Assert it decoded correctly.
    let dest_counter = dest_observed.load(Ordering::Acquire);
    assert_eq!(
        dest_counter, n,
        "destination must have decoded n from serde_json({{\"value\":n}}) payload"
    );

    // Fence starts at source_generation + 1 (activated generation).
    let expected_activated = envelope
        .body
        .source_generation
        .next()
        .expect("source generation has successor");
    match slot.fence().state() {
        FenceState::Active { generation } => assert_eq!(generation, expected_activated),
        other => panic!("expected Active at activated generation, got {other:?}"),
    }

    eprintln!(
        "[coop-shape-round-trip] SUCCESS: cooperative-shape envelope with value={n} \
         rehydrated into preempt-supervised actor at counter={dest_counter}"
    );
}
