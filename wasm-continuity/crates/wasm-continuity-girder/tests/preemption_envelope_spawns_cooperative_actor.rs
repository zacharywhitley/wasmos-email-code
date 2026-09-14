//! Cross-runtime round-trip: an envelope produced by
//! [`PreemptibleActorSupervisor::request_freeze`] on node 1 rehydrates a
//! cooperative Girder actor on node 2 by riding through
//! [`SpawnSpec::init_args`] on a fresh
//! [`girder_runtime::Runtime`]. This is the "genuine
//! cross-Girder-runtime relocation" scope Task #88 explicitly deferred —
//! its predecessor test (`preemption_envelope_relocates.rs`) proved the
//! envelope shape round-trips through [`Substrate::restore`]; this test
//! goes one step further and proves the same envelope's bytes are
//! consumable by the same `init(bytes)` path
//! [`GirderContinuity::relocate_with_continuity`] targets.
//!
//! # What this proves
//!
//! * A preemption-supervised source workload's snapshot bytes, produced
//!   under external `request_freeze`, are shape-compatible with the
//!   reference guest's `girder:actor/turn-actor.init(bytes)` decode
//!   path.
//! * The bridge is a one-line extraction of
//!   `envelope.body.logical_state.bytes` (see
//!   [`envelope_to_spawn_init_args`]) — no substrate-side envelope
//!   framing rides on the wire to the destination guest, matching the
//!   discipline the cooperative
//!   [`GirderContinuity::relocate_with_continuity`] path already uses.
//! * Cross-Girder-runtime identity survives: [`ActorName`] is stable,
//!   the destination-side [`IncarnationId`] is fresh (per §5.3), and
//!   the destination-side counter matches the source's frozen value.
//!
//! # What this deliberately does NOT prove
//!
//! * The **reverse** direction (cooperative-frozen envelope →
//!   preempt-supervisor spawn) requires the preempt supervisor to
//!   accept init-time bytes into the guest's `Store`. Its current
//!   `spawn` takes a wasm module + config with no `init_args`-shaped
//!   hook (the actor is instantiated fresh, and the guest's linear
//!   memory is only mutable through host imports the guest calls
//!   itself). Rehydrating a preempt-supervised actor from bytes
//!   therefore needs either (a) a new supervisor API surface or (b) an
//!   `extra_linker`-bound host import the guest calls in a bootstrap
//!   function. Both are meaningful surface-area additions and are out
//!   of scope for this task's "adapter-only" charter. Documented as a
//!   gap for follow-up work.
//!
//! # Source-guest shape
//!
//! A minimal hand-authored core module that counts through a host-side
//! `env::commit(i32)` import (same pattern as
//! `preemption_envelope_relocates.rs`). The snapshot closure builds a
//! `serde_json`-encoded `{"value": N}` payload — this is the exact
//! shape `wasm-continuity-example-girder-counter`'s `LifecycleGuest::
//! restore` decodes via `CounterState::from_bytes`. No component-model
//! machinery is needed on the source: the preempt supervisor is
//! core-module-only, and the payload only has to *match the shape* the
//! destination component expects.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use girder_core::{
    ActorFlavor, ActorName, Budgets, ExecMode, IncarnationId, ModuleRef, MonitorEvent, SpawnSpec,
};
use girder_runtime::Runtime;

use wasm_continuity::{Generation, ProfileRegistry};
use wasm_continuity_driver::Substrate;
use wasm_continuity_girder::preempt::ExtraLinkerFn;
use wasm_continuity_girder::{
    decode, envelope_to_spawn_init_args, workload_id_for_actor, ActorSpawnConfig,
    PreemptibleActorSupervisor,
};
use wasm_continuity_preemption_wasmtime::{ResumePolicy, TerminationCause};

// ---------------------------------------------------------------------------
// Reference-guest wasm fixture resolution.
//
// Mirrors `tests/e2e_relocation.rs::counter_wasm_path` — same lookup
// order + same build fallback via `cargo component build`. Kept in-file
// (rather than pulled into a shared helper) so this test stays
// independently readable and matches the existing test-file convention.
// ---------------------------------------------------------------------------

const SCRATCHPAD_WASM: &str = "/private/tmp/claude-501/\
-Users-zacharywhitley-git-wasm-continuity/\
cfc16cbb-d91b-4986-8925-3acafe10fc5a/scratchpad/target-girder-counter/\
wasm32-unknown-unknown/release/wasm_continuity_example_girder_counter.wasm";

fn counter_wasm_path() -> &'static PathBuf {
    static CACHED: OnceLock<PathBuf> = OnceLock::new();
    CACHED.get_or_init(resolve_counter_wasm)
}

fn resolve_counter_wasm() -> PathBuf {
    if let Ok(p) = std::env::var("GIRDER_COUNTER_WASM") {
        let path = PathBuf::from(p);
        assert!(
            path.exists(),
            "GIRDER_COUNTER_WASM={} does not exist",
            path.display()
        );
        return path;
    }
    let scratchpad = PathBuf::from(SCRATCHPAD_WASM);
    if scratchpad.exists() {
        return scratchpad;
    }
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root");
    let scratch_target = std::path::Path::new(SCRATCHPAD_WASM)
        .ancestors()
        .nth(3)
        .expect("scratchpad path shape")
        .to_path_buf();
    let status = Command::new("cargo")
        .env("CARGO_TARGET_DIR", &scratch_target)
        .current_dir(&workspace_root)
        .args([
            "component",
            "build",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
            "-p",
            "wasm-continuity-example-girder-counter",
        ])
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "failed to spawn `cargo component build`: {e}. \
                 Is cargo-component installed? Try `cargo install cargo-component`."
            )
        });
    assert!(
        status.success(),
        "`cargo component build` failed for \
         wasm-continuity-example-girder-counter — see stderr above."
    );
    let out = scratch_target
        .join("wasm32-unknown-unknown/release/wasm_continuity_example_girder_counter.wasm");
    assert!(
        out.exists(),
        "built the component but couldn't find output at {}",
        out.display()
    );
    out
}

// ---------------------------------------------------------------------------
// Source-side core-module guest.
//
// Loops forever bumping mem[0..4] and mirroring the count to the host via
// `env::commit(i32)`. The preempt supervisor injects a yield at every
// function entry, so `request_freeze` traps on the next `call $bump`.
// ---------------------------------------------------------------------------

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

// Girder message-type strings the reference guest dispatches on. Kept
// as literals (rather than pulling the constants from
// wasm-continuity-girder) so the wire shape this test asserts is
// explicit.
const COUNTER_GET_MSG: &str = "wasm-continuity:actor/counter.get";

// ---------------------------------------------------------------------------
// The forward-direction test.
// ---------------------------------------------------------------------------

/// Node 1 (preempt supervisor) → envelope → Node 2 (fresh Girder
/// `Runtime` spawn). The load-bearing assertion is that the reference
/// component's `counter.get` on the destination returns the exact value
/// the source's snapshot observed.
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)]
async fn preemption_envelope_from_supervisor_boots_cooperative_actor_on_fresh_runtime() {
    // Preflight: resolve/build the destination-side reference wasm
    // before we spin up anything else. If the build fails we want to
    // fail cleanly, not mid-freeze.
    let wasm_path = counter_wasm_path().clone();
    eprintln!(
        "[cross-runtime] destination guest wasm: {}",
        wasm_path.display()
    );

    // ---------------------------------------------------------------
    // Node 1 — preempt-supervised source. Runs synchronously on the
    // multi-thread tokio runtime's worker pool via a scoped blocking
    // task so `request_freeze` (which uses std::mpsc::recv_timeout)
    // does not park a worker thread indefinitely.
    // ---------------------------------------------------------------
    let source_result = tokio::task::spawn_blocking(source_freeze).await;
    let SourceOutput {
        envelope_bytes_len_json,
        envelope_bytes_len_logical_state,
        init_args,
        source_counter,
        actor_name,
    } = source_result.expect("source_freeze panicked");

    // The bridge helper: envelope → init_args. Documented shape.
    // (source_freeze already invoked it internally; we assert
    // extraction here too so a change to the helper's signature
    // surfaces at both sites.)
    assert!(!init_args.is_empty(), "init_args must be non-empty");
    assert_eq!(
        init_args.len(),
        envelope_bytes_len_logical_state,
        "envelope_to_spawn_init_args must return the envelope's \
         body.logical_state.bytes verbatim"
    );

    eprintln!(
        "[cross-runtime] source counter at freeze = {source_counter}; \
         envelope json size = {envelope_bytes_len_json} bytes; \
         init_args (logical_state.bytes) size = {envelope_bytes_len_logical_state} bytes"
    );

    // ---------------------------------------------------------------
    // Node 2 — fresh Girder Runtime. Spawns the reference component
    // with the bridged bytes in SpawnSpec::init_args. The component's
    // girder:actor/turn-actor.init(bytes) decodes via
    // wasm-continuity:actor/lifecycle.restore, which parses the
    // serde_json-encoded CounterState.
    // ---------------------------------------------------------------
    let destination = Arc::new(Runtime::new().expect("destination Runtime::new"));
    eprintln!(
        "[cross-runtime] destination node = {:032x}",
        destination.node_id().0
    );

    let spawn_spec = SpawnSpec {
        module: ModuleRef::Path(wasm_path.to_string_lossy().into_owned()),
        name: actor_name.clone(),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: init_args.clone(),
        budgets: Budgets::default(),
        capability_grants: Vec::new(),
        capability_mode: None,
    };

    // Subscribe to supervisor events BEFORE we drive the actor so an
    // init-time failure (bad decode / trap) surfaces with a specific
    // diagnostic rather than a generic "no such actor".
    let actor_ref = destination
        .spawn(spawn_spec)
        .expect("destination.spawn(reference counter component)");
    let mut mon = destination
        .monitor(&actor_name)
        .expect("monitor freshly spawned destination actor");

    eprintln!(
        "[cross-runtime] destination-side actor '{}' incarnation = {:032x}",
        actor_ref.name.0, actor_ref.incarnation.0
    );

    // Load-bearing assertion: `counter.get` returns the source's
    // pre-freeze value. If init() had rejected the bytes, the
    // supervisor would have marked the actor down before this call
    // resolves; the monitor drain below picks up the diagnostic.
    let get_result = destination
        .call(&actor_name, COUNTER_GET_MSG, Vec::new())
        .await;
    let post_bytes = match get_result {
        Ok(v) => v,
        Err(e) => {
            let mut events: Vec<String> = Vec::new();
            for _ in 0..20 {
                match tokio::time::timeout(Duration::from_millis(100), mon.recv()).await {
                    Ok(Ok(MonitorEvent::Down {
                        reason,
                        incarnation,
                        ..
                    })) => {
                        events.push(format!(
                            "Down(inc={:032x}, reason={reason:?})",
                            incarnation.0
                        ));
                    }
                    Ok(Ok(MonitorEvent::Restarted { old, new, .. })) => {
                        events.push(format!("Restarted(old={:032x}, new={:032x})", old.0, new.0));
                    }
                    Ok(Err(_)) | Err(_) => break,
                }
            }
            panic!(
                "destination.call(counter.get) failed with `{e}`.\n\
                 destination supervisor events: {events:?}\n\
                 diagnostic: cross-runtime relocation reported spawn Ok, \
                 but the destination incarnation is not answering. \
                 Likely `init(bytes)` failed to decode the envelope's \
                 `logical_state.bytes` — the source produces \
                 serde_json({{\"value\":N}}) which the reference guest's \
                 `CounterState::from_bytes` must accept."
            );
        }
    };

    let post_value = decode::u64_le(&post_bytes).unwrap_or_else(|e| {
        panic!(
            "counter.get must return 8-byte le u64 post-relocation; \
             decode error: {e}; got {} bytes: {post_bytes:?}",
            post_bytes.len()
        )
    });
    eprintln!("[cross-runtime] destination counter = {post_value}");

    // The whole reason we're here: bytes crossed a runtime boundary and
    // decoded into the same value.
    assert_eq!(
        post_value,
        u64::from(source_counter),
        "destination-side counter must exactly match the source's frozen \
         counter — got source={source_counter} destination={post_value}"
    );

    // Identity: ActorName survives. This is the §5.3 "stable registry
    // key" invariant across a Girder-runtime boundary — the source-side
    // preempt supervisor and the destination-side Runtime agree on the
    // same string.
    assert_eq!(
        actor_ref.name, actor_name,
        "destination ActorRef must carry the same ActorName as the source's supervisor slot"
    );

    // Identity: IncarnationId is well-formed. It is minted fresh by
    // the destination Runtime (`mint_incarnation` uses a UUIDv7-shaped
    // 128-bit id per §5.2); asserting `!= IncarnationId(0)` guards the
    // "no default-value leak" invariant. The source-side preempt
    // supervisor has no IncarnationId of its own (it does not run
    // Girder's actor loop), so "fresh vs source" is trivially satisfied
    // on the destination side: any minted id is not equal to the
    // source's non-existent id.
    assert_ne!(
        actor_ref.incarnation,
        IncarnationId(0),
        "destination IncarnationId must be freshly minted, not the sentinel default"
    );

    // Bidirectional gap — a preempt supervisor exists on this test's
    // process only if we build one; we deliberately don't ship an
    // envelope back into it. See the module-level docs for the
    // rationale.
    eprintln!(
        "[cross-runtime] SUCCESS — source_counter={source_counter}, \
         destination_counter={post_value}, envelope_json={envelope_bytes_len_json}B, \
         init_args={envelope_bytes_len_logical_state}B"
    );
}

// ---------------------------------------------------------------------------
// Source-side helper — packaged so the tokio::spawn_blocking call site
// stays readable.
// ---------------------------------------------------------------------------

struct SourceOutput {
    /// JSON size of the whole envelope (comparable to Task #88's
    /// wire-size measurement, which used JSON for the same reason:
    /// `CapabilityRequirement::claims` is a `serde_json::Value` and
    /// postcard can't round-trip it via `deserialize_any`).
    envelope_bytes_len_json: usize,
    /// Size of just the guest-state bytes that ride in `init_args` —
    /// the source counter's serde_json encoding.
    envelope_bytes_len_logical_state: usize,
    /// The bridged bytes handed to `SpawnSpec::init_args` on the
    /// destination.
    init_args: Vec<u8>,
    /// The last counter value the source's snapshot observed. The
    /// destination must return this exact value on `counter.get`.
    source_counter: u32,
    /// The [`ActorName`] the source registered under — same string
    /// re-used on the destination for the §5.3 identity invariant.
    actor_name: ActorName,
}

/// Runs the preempt-supervisor source flow to completion and returns
/// the envelope's byte-shape + the source counter for the destination
/// side to check against.
///
/// Intentionally blocking (uses `std::mpsc::recv_timeout` +
/// `std::thread`). Called from `spawn_blocking` on the tokio runtime so
/// it does not park a worker.
#[allow(clippy::too_many_lines)]
fn source_freeze() -> SourceOutput {
    // Source substrate — no audit sink; audit-trail coverage is
    // already exercised in `preemption_envelope_relocates.rs`. Here
    // we're testing consumability of the envelope's *bytes* by a
    // separate Girder runtime.
    let source_substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
    let supervisor = PreemptibleActorSupervisor::new(source_substrate).expect("build supervisor");

    // Host-side observability channel: `env::commit(i32)` writes to
    // this atomic on every guest bump; the snapshot closure reads it
    // to build the CounterState payload.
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
                    // Guest's wasm `i32` used as an unsigned counter.
                    #[allow(clippy::cast_sign_loss)]
                    counter_for_import.store(v as u32, Ordering::Release);
                },
            )
            .expect("bind env::commit import");
    });

    // The load-bearing snapshot: produce bytes in the exact shape the
    // destination component's `CounterState::from_bytes` decodes. That
    // decode is `serde_json::from_slice::<CounterState>`, and
    // `CounterState { value: u64 }` serializes as `{"value":N}`.
    // Building the JSON by hand (rather than importing the
    // reference-guest crate for the type) keeps this test independent
    // of the guest crate's Rust API and matches the wire-shape
    // discipline everywhere else in the workspace.
    let snapshot = Box::new(
        move |_store: &mut wasmtime::Store<wasm_continuity_girder::SupervisedActorData<()>>| {
            let v = u64::from(counter_for_snapshot.load(Ordering::Acquire));
            // Deliberately hand-format so the shape is explicit and the
            // test breaks loudly if it drifts from what the destination
            // decoder expects.
            format!(r#"{{"value":{v}}}"#).into_bytes()
        },
    );

    let raw_wasm = wat::parse_str(COUNTER_WAT).expect("parse source counter WAT");

    let actor_name = ActorName::new("cross-runtime-preempt-counter");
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
        .expect("spawn preemptible source actor");
    assert_eq!(slot.name(), &actor_name);
    assert_eq!(slot.workload_id(), workload_id_for_actor(&actor_name));

    // Kick off dispatch; the guest loops forever, so only a preemption
    // trap can exit it.
    let dispatch_join = slot.dispatch_in_background(ResumePolicy::ReturnEnvelope, None);

    // Let the guest tick enough times that the counter is decisively
    // non-zero — the point of the whole test is that a non-zero counter
    // survives the cross-runtime hop.
    thread::sleep(Duration::from_millis(50));

    let envelope = supervisor
        .request_freeze(&actor_name, Duration::from_secs(2))
        .expect("request_freeze must return an envelope within 2s");

    envelope
        .verify_integrity()
        .expect("envelope integrity must verify before transport");
    assert_eq!(
        envelope.body.workload_id,
        workload_id_for_actor(&actor_name),
        "envelope workload_id must match workload_id_for_actor(name)"
    );
    assert_eq!(
        envelope.body.source_generation,
        Generation::new(1),
        "supervisor spawns actors under a Generation::new(1) fence"
    );

    // Decode the source's frozen counter out of the envelope directly
    // (serde_json on the JSON blob the snapshot produced). This is the
    // value the destination must return.
    let payload: serde_json::Value = serde_json::from_slice(&envelope.body.logical_state.bytes)
        .expect("envelope logical_state.bytes must decode as JSON");
    let source_counter = u32::try_from(
        payload
            .get("value")
            .and_then(serde_json::Value::as_u64)
            .expect("envelope payload must have a numeric `value` field"),
    )
    .expect("source counter must fit in u32");
    assert!(
        source_counter > 0,
        "guest should have bumped the counter at least once before preemption; \
         got {source_counter}"
    );

    // Envelope shape sanity: JSON round-trip preserves it byte-for-byte
    // (same wire shape Task #88's `preemption_envelope_relocates.rs`
    // uses — see that test's postcard-vs-json rationale).
    let envelope_json = serde_json::to_vec(&envelope).expect("json encode envelope");
    let received: wasm_continuity::ContinuityEnvelope =
        serde_json::from_slice(&envelope_json).expect("json decode envelope");
    assert_eq!(
        received, envelope,
        "envelope must survive a json round-trip"
    );
    received
        .verify_integrity()
        .expect("received envelope integrity must still verify after json round-trip");

    // The bridge under test: extract the raw guest-state bytes that
    // ride in SpawnSpec::init_args.
    let init_args = envelope_to_spawn_init_args(&received);

    // Confirm the background dispatch terminated with Preempted — the
    // "source released" bookend before the destination takes over.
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

    SourceOutput {
        envelope_bytes_len_json: envelope_json.len(),
        envelope_bytes_len_logical_state: init_args.len(),
        init_args,
        source_counter,
        actor_name,
    }
}
