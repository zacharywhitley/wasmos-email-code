//! End-to-end runtime test: load the reference continuity-capable Girder
//! actor into a real [`Runtime`], mutate its logical state, drive
//! [`GirderContinuity::relocate_with_continuity`] to migrate it to a
//! destination [`Runtime`], and assert that the counter's value survives
//! the substrate change (§31 strategic result: logical identity survives
//! execution-substrate changes).
//!
//! Sibling to `tests/type_shapes.rs` — that file is the compile-only
//! integration; this one is the runtime one.
//!
//! # Fixture resolution
//!
//! The reference `.wasm` is located via, in order:
//!
//! 1. `GIRDER_COUNTER_WASM` — explicit path override.
//! 2. A pre-built artefact in the ephemeral scratchpad the guest-side
//!    agent produced (`target-girder-counter/wasm32-unknown-unknown/
//!    release/wasm_continuity_example_girder_counter.wasm`).
//! 3. Building the guest at test time via `cargo component build
//!    --release --target wasm32-unknown-unknown -p
//!    wasm-continuity-example-girder-counter`.
//!
//! (3) requires `cargo-component`; if it isn't installed the panic
//! message tells the user to `cargo install cargo-component`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, MonitorEvent, SpawnSpec};
use girder_runtime::Runtime;

use wasm_continuity::{Generation, ProfileRegistry};
use wasm_continuity_driver::{AuditSink, Substrate, VecAuditSink};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_girder::{
    decode, workload_id_for_actor, GirderContinuity, RelocationOutcome, RelocationRequest,
    LIFECYCLE_AT_SAFE_POINT_VERB,
};
use wasm_continuity_placement::{Destination, EagerPolicy};

// ---------------------------------------------------------------------------
// Fixture resolution.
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
    // 1. Explicit env override.
    if let Ok(p) = std::env::var("GIRDER_COUNTER_WASM") {
        let path = PathBuf::from(p);
        assert!(
            path.exists(),
            "GIRDER_COUNTER_WASM={} does not exist",
            path.display()
        );
        return path;
    }

    // 2. Pre-built scratchpad artefact from a sibling agent's build.
    let scratchpad = PathBuf::from(SCRATCHPAD_WASM);
    if scratchpad.exists() {
        return scratchpad;
    }

    // 3. Build at test time via cargo-component. Uses a dedicated
    //    CARGO_TARGET_DIR so we don't clash with the crate under test.
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root");
    let scratch_target = std::path::Path::new(SCRATCHPAD_WASM)
        .ancestors()
        .nth(3) // .../scratchpad/target-girder-counter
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
         wasm-continuity-example-girder-counter — see stderr above \
         (cargo-component installed?)"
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
// Girder helpers.
// ---------------------------------------------------------------------------

const COUNTER_INCREMENT_VERB: &str = "wasm-continuity:actor/counter.increment";
const COUNTER_GET_VERB: &str = "wasm-continuity:actor/counter.get";

fn counter_spawn_spec(wasm_path: &std::path::Path, name: &str) -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path(wasm_path.to_string_lossy().into_owned()),
        name: ActorName::new(name),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: Vec::new(),
        budgets: Budgets::default(),
        capability_grants: Vec::new(),
        capability_mode: None,
    }
}

// ---------------------------------------------------------------------------
// Test.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)]
async fn girder_actor_relocates_with_state_preservation() {
    // Preflight — resolve/build the .wasm before starting the clock.
    let wasm = counter_wasm_path();
    eprintln!("[e2e] using guest wasm: {}", wasm.display());

    let started = Instant::now();

    // Two Runtimes: source + destination. Distinct NodeIds are minted
    // per-runtime by Girder itself.
    let source = Arc::new(Runtime::new().expect("source Runtime::new"));
    let destination = Arc::new(Runtime::new().expect("destination Runtime::new"));
    assert_ne!(
        source.node_id().0,
        destination.node_id().0,
        "two Runtimes must mint distinct NodeIds"
    );
    eprintln!(
        "[e2e] source node = {:032x}, destination node = {:032x}",
        source.node_id().0,
        destination.node_id().0,
    );

    // Note on peer wiring: `wasm-continuity-girder` is documented (see
    // src/lib.rs "Non-goals" section) as an *in-process* orchestrator —
    // it dispatches via `Runtime::spawn` on the registered peer's
    // `Arc<Runtime>`, not via `call_remote` / `PeerLink`. So loopback
    // `connect()` is not required for the relocation path here; we
    // register the destination directly as a peer below.

    // Actor name — reused on source and destination (§5.3: ActorName
    // stable, IncarnationId new).
    let actor_name = ActorName::new("relocatable-counter");
    let spawn_spec = counter_spawn_spec(wasm, actor_name.0.as_str());

    // Spawn the actor on the source runtime.
    let actor_ref = source
        .spawn(spawn_spec.clone())
        .expect("source.spawn(counter component)");
    eprintln!(
        "[e2e] spawned actor '{}' with incarnation {:032x} on source",
        actor_ref.name.0, actor_ref.incarnation.0,
    );

    // Subscribe to the actor's supervision events BEFORE our first call
    // so we can surface an init-time failure with a specific diagnostic
    // (girder-runtime's `spawn` returns Ok immediately and instantiates
    // the component asynchronously — a WIT-world mismatch, missing
    // export, or trap in init surfaces as a `Down` event, not as an
    // error from `spawn`).
    let mut mon = source
        .monitor(&actor_name)
        .expect("monitor a freshly spawned actor");

    // Verify the actor is at a safe point before we drive it — this call
    // exercises the same Runtime::call routing the relocation flow
    // depends on for `wasm-continuity:actor/lifecycle.at-safe-point`.
    let safe_point_reply = match source
        .call(&actor_name, LIFECYCLE_AT_SAFE_POINT_VERB, Vec::new())
        .await
    {
        Ok(v) => v,
        Err(e) => {
            // Wait a moment for the supervisor's Down event to publish,
            // then drain the monitor for the actor's actual crash reason.
            // The supervisor retries up to restart_limit (8) times before
            // giving up, so give it multiple ticks.
            let mut supervisor_events: Vec<String> = Vec::new();
            for _ in 0..20 {
                match tokio::time::timeout(std::time::Duration::from_millis(100), mon.recv()).await
                {
                    Ok(Ok(MonitorEvent::Down {
                        reason,
                        incarnation,
                        ..
                    })) => {
                        supervisor_events.push(format!(
                            "Down(inc={:032x}, reason={reason:?})",
                            incarnation.0
                        ));
                        break;
                    }
                    Ok(Ok(MonitorEvent::Restarted { old, new, .. })) => {
                        supervisor_events
                            .push(format!("Restarted(old={:032x}, new={:032x})", old.0, new.0));
                    }
                    Ok(Err(_)) | Err(_) => {}
                }
            }
            let still_registered = source.actor_ref(&actor_name).is_some();
            panic!(
                "source.call(at-safe-point) failed with `{e}`.\n\
                 supervisor events captured: {supervisor_events:?}\n\
                 still registered post-failure: {still_registered}\n\
                 diagnostic: this is the acid test firing — the reference \
                 component `wasm-continuity-example-girder-counter` exports \
                 only `wasm-continuity:actor/{{lifecycle,counter}}`, but \
                 Girder's `Runtime::spawn` uses `bind::TurnActor::\
                 instantiate_async` which requires the component to export \
                 `girder:actor/turn-actor` (init + handle). Additionally, \
                 `Runtime::call(name, message_type, payload)` routes to the \
                 actor's `handle(msg)` with `msg.message-type = message_type`; \
                 it does NOT invoke a specific WIT export by verb path. So the \
                 verb-path constants in wasm-continuity-girder \
                 (`LIFECYCLE_FREEZE_VERB` etc.) are message-type strings the \
                 actor's `handle` must dispatch on — but the reference actor \
                 has no `handle`. The reference component needs a Girder \
                 turn-actor shim that dispatches message_type onto its \
                 lifecycle/counter exports (or wasm-continuity-girder needs \
                 a wasmtime-native dispatch path that bypasses `Runtime::call` \
                 and invokes the exports directly). See the parent agent's \
                 report."
            );
        }
    };
    assert_eq!(
        safe_point_reply.first().copied(),
        Some(1),
        "at-safe-point must return true for a freshly-spawned counter; got: {safe_point_reply:?}"
    );

    // Drive some state changes: five increments.
    for i in 0..5 {
        source
            .call(&actor_name, COUNTER_INCREMENT_VERB, Vec::new())
            .await
            .unwrap_or_else(|e| panic!("increment #{i} failed: {e}"));
    }

    // Confirm counter == 5 pre-migration.
    let pre = source
        .call(&actor_name, COUNTER_GET_VERB, Vec::new())
        .await
        .expect("source.call(counter.get) pre-migration");
    let pre_value = decode::u64_le(&pre).unwrap_or_else(|e| {
        panic!(
            "counter.get should return an 8-byte le u64 pre-migration; \
             decode error: {e}; got {} bytes: {:?}",
            pre.len(),
            pre
        )
    });
    eprintln!("[e2e] pre-migration counter value = {pre_value}");
    assert_eq!(pre_value, 5, "pre-migration counter must be 5");

    // Build a Substrate with an in-memory audit sink so we can inspect
    // the lifecycle event trail after migration.
    let audit_sink: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
    let audit_dyn: Arc<dyn AuditSink> = audit_sink.clone();
    let substrate = Substrate::new(ProfileRegistry::new()).with_audit(audit_dyn);
    let mut gc = GirderContinuity::new(substrate);
    gc.register_peer(destination.node_id(), destination.clone());

    // Point EagerPolicy at the destination — the ID mangling wasm-
    // continuity-girder does internally is `format!("{:032x}", node.0)`,
    // and it looks up peers using the SAME formatting on the peer map
    // key, so both sides must match.
    let dest_id = format!("{:032x}", destination.node_id().0);
    let policy = EagerPolicy::new(Destination {
        id: dest_id.clone(),
        handoff_url: format!("girder://{dest_id}"),
        features: Vec::new(),
        metadata: serde_json::Value::Null,
    });

    // Fence guarding the source workload. Must be constructed with the
    // exact same WorkloadId that `GirderContinuity::relocate_with_continuity`
    // uses internally — otherwise `Substrate::begin_freeze` rejects the
    // freeze with a "workload id mismatch" InvalidTransition. The internal
    // derivation is blake3-of-actor-name → first 16 bytes → UUID
    // (`workload_id_for_actor` in wasm-continuity-girder/src/lib.rs).
    let fence = FenceGuard::new(workload_id_for_actor(&actor_name), Generation::new(1));

    // Drive the relocation.
    let outcome = gc
        .relocate_with_continuity(
            RelocationRequest {
                source: source.clone(),
                actor: actor_name.clone(),
                spawn_spec: spawn_spec.clone(),
                fence,
            },
            &policy,
        )
        .expect("relocate_with_continuity must succeed");
    let destination_node = match outcome {
        RelocationOutcome::Relocated { destination_node } => destination_node,
        other => panic!("expected Relocated, got {other:?}"),
    };
    assert_eq!(
        destination_node.0,
        destination.node_id().0,
        "relocation must land on the peer we registered"
    );
    eprintln!("[e2e] relocated to node {:032x}", destination_node.0,);

    // Subscribe to destination supervisor events BEFORE our first
    // destination-side call so we can surface an init-time failure with
    // a specific diagnostic.
    let mut dest_mon = destination
        .monitor(&actor_name)
        .expect("monitor destination actor");

    // Assert state preservation on the destination — the ActorName is
    // the same (§5.3), the IncarnationId is fresh.
    let post_result = destination
        .call(&actor_name, COUNTER_GET_VERB, Vec::new())
        .await;
    let post = match post_result {
        Ok(v) => v,
        Err(e) => {
            let mut events: Vec<String> = Vec::new();
            for _ in 0..20 {
                match tokio::time::timeout(std::time::Duration::from_millis(100), dest_mon.recv())
                    .await
                {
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
                 diagnostic: relocation reported Ok, but the destination \
                 incarnation is not answering. Likely init() rejected the \
                 postcard-encoded ContinuityEnvelope that \
                 GirderContinuity::relocate_with_continuity puts into \
                 SpawnSpec::init_args.",
            );
        }
    };
    let post_value = decode::u64_le(&post).unwrap_or_else(|e| {
        panic!(
            "counter.get should return an 8-byte le u64 post-migration; \
             decode error: {e}; got {} bytes: {:?}",
            post.len(),
            post
        )
    });
    eprintln!("[e2e] post-migration counter value = {post_value}");
    assert_eq!(
        post_value, pre_value,
        "counter state must survive relocation (pre={pre_value}, post={post_value})"
    );

    // Assert source is fenced — the source Runtime stopped the actor
    // when relocation completed, so subsequent calls should error.
    let src_after = source.call(&actor_name, COUNTER_GET_VERB, Vec::new()).await;
    assert!(
        src_after.is_err(),
        "source-side call must fail after relocation; got Ok({:?})",
        src_after.as_ref().map(std::vec::Vec::len)
    );
    eprintln!(
        "[e2e] source-side call after relocation errored as expected: {:?}",
        src_after.err()
    );

    // Assert audit trail — begin_freeze emits FreezeRequested,
    // SafePointReached, SnapshotGenerated; commit_fence emits
    // SourceFenced; and DestinationActivated is emitted on restore
    // (not by the source-side orchestrator, but if it were the caller
    // would emit it — we check the events actually produced here).
    let events = audit_sink.events();
    let event_names: Vec<&'static str> = events
        .iter()
        .map(|e| match e {
            wasm_continuity::ContinuityEvent::FreezeRequested { .. } => "FreezeRequested",
            wasm_continuity::ContinuityEvent::SafePointReached { .. } => "SafePointReached",
            wasm_continuity::ContinuityEvent::SnapshotGenerated { .. } => "SnapshotGenerated",
            wasm_continuity::ContinuityEvent::SourceFenced { .. } => "SourceFenced",
            wasm_continuity::ContinuityEvent::DestinationActivated { .. } => "DestinationActivated",
            wasm_continuity::ContinuityEvent::EffectReconciled { .. } => "EffectReconciled",
            wasm_continuity::ContinuityEvent::MigrationRejected { .. } => "MigrationRejected",
            _ => "OtherContinuityEvent",
        })
        .collect();
    eprintln!("[e2e] audit trail: {event_names:?}");
    for expected in [
        "FreezeRequested",
        "SafePointReached",
        "SnapshotGenerated",
        "SourceFenced",
    ] {
        assert!(
            event_names.contains(&expected),
            "audit trail missing '{expected}'; got {event_names:?}"
        );
    }

    let elapsed = started.elapsed();
    eprintln!(
        "[e2e] SUCCESS — pre={pre_value}, post={post_value}, cold-run wallclock = {elapsed:?}",
    );
}
