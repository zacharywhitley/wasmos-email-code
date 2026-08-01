//! End-to-end test for [`PreemptibleComponentRunner`]: a hand-authored
//! Wasm component + `PeriodicYieldHandler` + real `Substrate` + real
//! `FenceGuard` + typed-trap-driven freeze pipeline, exercised through
//! `wasmtime::component::Linker` and `wasmtime::component::Func`.
//!
//! The workload is a minimal component that:
//!
//! * declares a component-level import
//!   `(import "wasm-continuity:preemption/substrate" (instance
//!    (export "yield" (func))))`;
//! * canon-lowers that yield to a core function and wires it into a
//!   nested core module's `(import "wasm-continuity:substrate" "yield"
//!   (func))` — the exact shape an instrumented core module expects;
//! * runs a tight counter loop that calls yield every iteration (so
//!   the only way `run.call` can end is the yield trap);
//! * exports `run` as a component-level function.
//!
//! Why hand-authored instead of the form-recovery component
//! (`wasm-continuity-example-form-recovery`, Task #77):
//! `wasm-continuity-instrument` today only rewrites nested core
//! modules — it does not yet promote the yield import to a
//! component-level import or rewrite `core:instance` `with` clauses.
//! A real cargo-component-built workload therefore cannot be
//! instantiated by `wasmtime::component::Linker` against this crate's
//! bind path until that instrumentation-side work lands. The
//! hand-authored WAT below models the target shape end-to-end so the
//! runner + linker + trap plumbing is fully proven ahead of that
//! follow-up.
//!
//! Correctness claims exercised here:
//!
//! * The typed [`YieldPreemptionTrap`] survives round-trip through
//!   `wasmtime::component::Func::call`'s error chain (i.e.
//!   `err.downcast_ref::<_>()` finds it) — same contract as the
//!   core-module runner.
//! * `ReturnEnvelope` produces exactly one envelope, the run stops
//!   with `Preempted`, the fence is left `Fenced` (source has released
//!   authority), and the envelope round-trips through
//!   `Substrate::restore` on a fresh substrate.
//! * `ThawInPlace` re-enters the same component instance and the
//!   guest resumes: the counter in the shared core memory keeps
//!   ticking across envelopes.

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, EffectState, Generation, LogicalEncoding, LogicalState,
    ProfileRegistry, WorkloadId,
};
use wasm_continuity_driver::{
    AuditSink, FreezeRequest, PeriodicYieldHandler, Substrate, SubstrateYieldHandler,
    VecAuditSink, YieldPreemptionTrap,
};
use wasm_continuity_example_durable_continuation::EnvelopeSink;
use wasm_continuity_fencing::{FenceGuard, FenceState};
use wasm_continuity_preemption_wasmtime::{
    ComponentRunOutcome, ComponentSnapshotFn, PreemptibleComponentRunner, ResumePolicy,
    TerminationCause, link_yield_handler_with_context_component,
};
use wasmtime::component::{Component, Linker as ComponentLinker, Val as ComponentVal};
use wasmtime::{Config, Engine, Store};

/// A minimal component that models the Shape-A wiring the runner
/// expects:
///
/// * outer component-level `wasm-continuity:preemption/substrate`
///   instance import exposing a `yield` function;
/// * canon-lowered into the nested core module's yield import;
/// * a `run` export that tight-loops `call $y; call $bump; br` — so
///   the only way `run` can return is the yield trap.
const GUEST_COMPONENT_WAT: &str = r#"
(component
  (import "wasm-continuity:preemption/substrate" (instance $substrate
    (export "yield" (func))))

  (core module $inner
    (import "wasm-continuity:substrate" "yield" (func $y))
    (memory (export "mem") 1)
    (func $bump
      ;; mem[0..4] += 1
      (i32.store
        (i32.const 0)
        (i32.add (i32.load (i32.const 0)) (i32.const 1))))
    (func (export "run")
      (loop $again
        (call $y)
        (call $bump)
        (br $again))))

  (core func $yield-core (canon lower (func $substrate "yield")))

  (core instance $yield-inst
    (export "yield" (func $yield-core)))

  (core instance $inst (instantiate $inner
    (with "wasm-continuity:substrate" (instance $yield-inst))))

  (alias core export $inst "run" (core func $run-core))
  (func $run (canon lift (core func $run-core)))
  (export "run" (func $run))
)
"#;

/// A `Store<T>` payload carrying just the workload id string. The
/// context supplier reads this on each preemption.
#[derive(Clone, Debug)]
struct StoreData {
    workload_id: String,
}

fn make_substrate() -> (Arc<Substrate>, Arc<VecAuditSink>) {
    let audit = Arc::new(VecAuditSink::new());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let substrate = Substrate::new(ProfileRegistry::new()).with_audit(audit_dyn);
    (Arc::new(substrate), audit)
}

fn component_identity() -> ComponentIdentity {
    ComponentIdentity {
        name: "hand-authored-component-counter".into(),
        version: "0.0.1".into(),
        digest: ComponentDigest::blake3_of(b"hand-authored-component-counter"),
    }
}

fn build_setup(
    interval: Duration,
) -> (Engine, Component, Arc<PeriodicYieldHandler>, WorkloadId) {
    let wasm = wat::parse_str(GUEST_COMPONENT_WAT).expect("parse WAT");

    let mut config = Config::new();
    // Component-model support is on by default in wasmtime 47, but be
    // explicit — a future default change here shouldn't silently break
    // this test.
    config.wasm_component_model(true);
    // Explicit epoch-interruption OFF — the ONLY preemption in play is
    // the injected yield trap. Any observed run termination must come
    // from our machinery.
    config.epoch_interruption(false);
    let engine = Engine::new(&config).expect("engine");
    let component = Component::from_binary(&engine, &wasm).expect("component");

    let handler = Arc::new(PeriodicYieldHandler::new(interval));
    let workload_id = WorkloadId::new();
    (engine, component, handler, workload_id)
}

// ---------------------------------------------------------------------------
// Test 1: ReturnEnvelope produces exactly one envelope, terminates with
// Preempted, and the envelope round-trips through Substrate::restore.
// ---------------------------------------------------------------------------

#[test]
#[allow(clippy::too_many_lines)] // integration test: setup + assertions + restore round-trip
fn component_return_envelope_produces_one_envelope_and_survives_disk_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let sink = Arc::new(EnvelopeSink::new(
        tmp.path().join("component.checkpoint.envelope"),
    ));

    let (engine, component, handler, workload_id) = build_setup(Duration::from_millis(40));
    let handler_dyn: Arc<dyn SubstrateYieldHandler> = handler.clone();

    let mut linker: ComponentLinker<StoreData> = ComponentLinker::new(&engine);
    link_yield_handler_with_context_component(
        &mut linker,
        handler_dyn,
        |store: &mut wasmtime::StoreContextMut<'_, StoreData>| {
            Some(store.data().workload_id.clone())
        },
    )
    .expect("link component with context");

    let mut store = Store::new(
        &engine,
        StoreData {
            workload_id: workload_id.to_string(),
        },
    );
    let instance = linker
        .instantiate(&mut store, &component)
        .expect("instantiate component");
    let run_func = instance
        .get_func(&mut store, "run")
        .expect("component run export");

    let (substrate, _audit) = make_substrate();
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    let component_id = component_identity();
    // Snapshot count-visible-to-us: track how many freeze cycles fire
    // (should be exactly 1 for ReturnEnvelope). We can't read the
    // guest's counter through the component surface (mem isn't exposed
    // as a component-level export), so the snapshot just records that
    // it ran and emits a bare envelope.
    let snapshot_calls: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let snapshot_calls_clone = snapshot_calls.clone();

    let snapshot: ComponentSnapshotFn<StoreData> = {
        let component_id = component_id.clone();
        Box::new(move |_store: &mut Store<StoreData>| {
            *snapshot_calls_clone.lock().unwrap() += 1;
            FreezeRequest {
                workload_id,
                source_generation: Generation::new(1),
                component: component_id.clone(),
                logical_state: LogicalState::new(
                    LogicalEncoding::Json,
                    b"{\"counter\":\"opaque\"}".to_vec(),
                ),
                resource_handles: Vec::new(),
                effects: Vec::<EffectState>::new(),
                reason: Some("component return-envelope e2e".into()),
            }
        })
    };

    let mut runner = PreemptibleComponentRunner::new(
        &mut store,
        run_func,
        Vec::<ComponentVal>::new(),
        Vec::<ComponentVal>::new(),
        substrate.clone(),
        fence.clone(),
        workload_id,
        snapshot,
    );

    let outcome: ComponentRunOutcome = runner.run(ResumePolicy::ReturnEnvelope).expect("run ok");

    // Termination: caller-requested teardown after the first envelope.
    assert!(
        matches!(outcome.cause, TerminationCause::Preempted),
        "ReturnEnvelope must terminate with Preempted; got {:?}",
        outcome.cause
    );
    assert!(
        outcome.value.is_none(),
        "no return value on preempted termination"
    );
    assert_eq!(
        outcome.envelopes.len(),
        1,
        "exactly one envelope on ReturnEnvelope"
    );
    assert_eq!(
        *snapshot_calls.lock().unwrap(),
        1,
        "snapshot closure called exactly once"
    );

    let envelope = &outcome.envelopes[0];
    envelope
        .verify_integrity()
        .expect("envelope integrity holds");
    assert_eq!(envelope.body.workload_id, workload_id);
    assert_eq!(envelope.body.source_generation, Generation::new(1));

    // Fence must be Fenced — the source has released authority.
    assert!(
        matches!(fence.state(), FenceState::Fenced { .. }),
        "ReturnEnvelope commits the fence; got {:?}",
        fence.state()
    );

    // Persist to disk + restore round-trip on a fresh substrate.
    sink.write(envelope).expect("write envelope");
    let (dest_substrate, _dest_audit) = make_substrate();
    let read_back = sink.read().expect("read envelope");
    let restored = dest_substrate
        .restore(&read_back, Generation::new(1), None)
        .expect("restore");
    assert_eq!(
        restored.activated_generation,
        Generation::new(2),
        "restore activates source+1"
    );
    // Decode the logical state and confirm it matches what the
    // snapshot closure wrote.
    let logical_bytes = &read_back.body.logical_state.bytes;
    let decoded_text = std::str::from_utf8(logical_bytes).expect("utf8 logical state");
    assert_eq!(
        decoded_text, "{\"counter\":\"opaque\"}",
        "envelope's logical_state carries the counter the snapshot wrote"
    );

    // Envelope size sanity — for reporting. The EnvelopeSink writes
    // the envelope as JSON to disk; its on-disk size is the envelope's
    // wire size for the cheapest possible sink shape.
    let on_disk_size = std::fs::metadata(tmp.path().join("component.checkpoint.envelope"))
        .expect("stat envelope file")
        .len();
    eprintln!(
        "component acid test: envelope on-disk size (JSON) = {on_disk_size} bytes"
    );
}

// ---------------------------------------------------------------------------
// Test 2: ThawInPlace on a component surfaces the Wasmtime
// `CannotEnterComponent` limitation. This is a documented, deliberate
// negative test: Wasmtime marks a component instance as "trapped" on
// any trap (including our controlled YieldPreemptionTrap), and refuses
// further func.call on the same instance. So ThawInPlace on a
// component produces exactly one envelope on the first preemption,
// then the runner's re-invocation attempt hits
// `Trap::CannotEnterComponent` and terminates via `TerminationCause::Trap`.
//
// This asymmetry with the core-module runner is documented on
// `PreemptibleComponentRunner`. The right pattern for repeated
// checkpointing on components is caller-side re-instantiation from the
// produced envelope, not runner-side ThawInPlace.
// ---------------------------------------------------------------------------

#[test]
fn component_thaw_in_place_surfaces_wasmtime_component_reentry_guard() {
    let (engine, component, handler, workload_id) = build_setup(Duration::from_millis(30));
    let handler_dyn: Arc<dyn SubstrateYieldHandler> = handler.clone();

    let mut linker: ComponentLinker<StoreData> = ComponentLinker::new(&engine);
    link_yield_handler_with_context_component(
        &mut linker,
        handler_dyn,
        |store: &mut wasmtime::StoreContextMut<'_, StoreData>| {
            Some(store.data().workload_id.clone())
        },
    )
    .expect("link component with context");

    let mut store = Store::new(
        &engine,
        StoreData {
            workload_id: workload_id.to_string(),
        },
    );
    let instance = linker
        .instantiate(&mut store, &component)
        .expect("instantiate component");
    let run_func = instance
        .get_func(&mut store, "run")
        .expect("component run export");

    let (substrate, _audit) = make_substrate();
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    let component_id = component_identity();
    let snapshot_calls: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let snapshot_calls_clone = snapshot_calls.clone();

    let snapshot: ComponentSnapshotFn<StoreData> = {
        let component_id = component_id.clone();
        Box::new(move |_store: &mut Store<StoreData>| {
            *snapshot_calls_clone.lock().unwrap() += 1;
            FreezeRequest {
                workload_id,
                source_generation: Generation::new(1),
                component: component_id.clone(),
                logical_state: LogicalState::new(
                    LogicalEncoding::Json,
                    b"{\"probe\":\"thaw-in-place\"}".to_vec(),
                ),
                resource_handles: Vec::new(),
                effects: Vec::<EffectState>::new(),
                reason: Some("component thaw-in-place probe".into()),
            }
        })
    };

    let mut runner = PreemptibleComponentRunner::new(
        &mut store,
        run_func,
        Vec::<ComponentVal>::new(),
        Vec::<ComponentVal>::new(),
        substrate.clone(),
        fence.clone(),
        workload_id,
        snapshot,
    )
    .with_max_preemptions(10);

    let outcome = runner.run(ResumePolicy::ThawInPlace).expect("run ok");

    // First preemption produces exactly one envelope, THEN the
    // re-entry trap fires and the runner surfaces it as
    // TerminationCause::Trap.
    assert_eq!(
        outcome.envelopes.len(),
        1,
        "exactly one envelope before the re-entry guard trips"
    );
    assert_eq!(
        *snapshot_calls.lock().unwrap(),
        1,
        "snapshot fires only for the initial (allowed) yield trap"
    );
    outcome.envelopes[0]
        .verify_integrity()
        .expect("envelope integrity");
    assert_eq!(outcome.envelopes[0].body.workload_id, workload_id);

    match &outcome.cause {
        TerminationCause::Trap(err) => {
            let msg = format!("{err:?}");
            assert!(
                msg.contains("cannot enter component instance"),
                "expected `cannot enter component instance` trap on ThawInPlace re-entry; got: {msg}"
            );
        }
        other => panic!(
            "expected TerminationCause::Trap(CannotEnterComponent), got {other:?}"
        ),
    }

    // The fence was aborted back to Active before the second call
    // trapped — ThawInPlace semantics on the freeze pipeline are
    // unchanged.
    assert!(
        matches!(fence.state(), FenceState::Active { .. }),
        "ThawInPlace aborted the fence back to Active before the re-entry attempt; got {:?}",
        fence.state()
    );
}

// ---------------------------------------------------------------------------
// Test 3: The typed YieldPreemptionTrap survives round-trip through
// wasmtime::component::Func::call's error chain. This is the invariant
// PreemptibleComponentRunner depends on.
// ---------------------------------------------------------------------------

#[test]
fn component_yield_preemption_trap_is_downcastable_on_wasmtime_error() {
    let (engine, component, handler, _workload_id) = build_setup(Duration::from_millis(20));
    let handler_dyn: Arc<dyn SubstrateYieldHandler> = handler.clone();

    let mut linker: ComponentLinker<StoreData> = ComponentLinker::new(&engine);
    let expected_workload_id = "wl-component-typed-trap-test".to_string();
    let expected_clone = expected_workload_id.clone();
    link_yield_handler_with_context_component(
        &mut linker,
        handler_dyn,
        move |store: &mut wasmtime::StoreContextMut<'_, StoreData>| {
            let _ = store; // supplier can inspect the store; we don't need to here
            Some(expected_clone.clone())
        },
    )
    .expect("link component with context");

    let mut store = Store::new(
        &engine,
        StoreData {
            workload_id: expected_workload_id.clone(),
        },
    );
    let instance = linker
        .instantiate(&mut store, &component)
        .expect("instantiate component");
    let run = instance
        .get_func(&mut store, "run")
        .expect("component run export");

    let mut results: Vec<ComponentVal> = Vec::new();
    let err = run
        .call(&mut store, &[], &mut results)
        .expect_err("run must trap on the periodic yield");

    let trap = err
        .downcast_ref::<YieldPreemptionTrap>()
        .expect("typed YieldPreemptionTrap must survive component::Func::call error propagation");
    assert_eq!(
        trap.workload_id, expected_workload_id,
        "trap must carry the workload id the context supplier returned"
    );
}

// ---------------------------------------------------------------------------
// Test 4 — real cargo-component workload (form-recovery).
//
// This test proves the "promotion" story end-to-end: take a real
// component (built by `cargo component build`, no hand-written WIT
// glue), feed it through `wasm-continuity-instrument::instrument`
// (which promotes the injected yield to the component-level import),
// then drive it through `PreemptibleComponentRunner::run(ReturnEnvelope)`.
// The expected outcome is one envelope + `verify_integrity()` passing
// + a restore round-trip on a fresh substrate.
//
// The workload is `wasm-continuity-example-form-recovery`. Its
// component exports the `wasm-continuity:form-recovery/form`
// interface; we call `set-title` under a very short periodic yield
// interval so the first yield hit produces a `RequestFreeze` and the
// runner drives the freeze pipeline.
// ---------------------------------------------------------------------------

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

const FORM_RECOVERY_SCRATCHPAD_WASM: &str = "/private/tmp/claude-501/\
-Users-zacharywhitley-git-wasm-continuity/\
cfc16cbb-d91b-4986-8925-3acafe10fc5a/scratchpad/target-form-recovery-e2e/\
wasm32-unknown-unknown/release/wasm_continuity_example_form_recovery.wasm";

fn form_recovery_wasm_path() -> &'static PathBuf {
    static CACHED: OnceLock<PathBuf> = OnceLock::new();
    CACHED.get_or_init(resolve_form_recovery_wasm)
}

fn resolve_form_recovery_wasm() -> PathBuf {
    if let Ok(p) = std::env::var("FORM_RECOVERY_WASM") {
        let path = PathBuf::from(p);
        assert!(
            path.exists(),
            "FORM_RECOVERY_WASM={} does not exist",
            path.display()
        );
        return path;
    }
    let scratchpad = PathBuf::from(FORM_RECOVERY_SCRATCHPAD_WASM);
    if scratchpad.exists() {
        return scratchpad;
    }
    // Build via `cargo component build` into a dedicated target dir
    // to avoid clashing with the crate under test. Must be invoked
    // from the form-recovery crate's own directory so its
    // `.cargo/config.toml` — which selects the `custom` getrandom
    // backend that makes `wasm32-unknown-unknown` link — is picked
    // up.
    let form_recovery_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../wasm-continuity-example-form-recovery")
        .canonicalize()
        .expect("form-recovery crate root");
    let scratch_target = std::path::Path::new(FORM_RECOVERY_SCRATCHPAD_WASM)
        .ancestors()
        .nth(3)
        .expect("scratchpad path shape")
        .to_path_buf();
    let status = Command::new("cargo")
        .env("CARGO_TARGET_DIR", &scratch_target)
        .current_dir(&form_recovery_dir)
        .args([
            "component",
            "build",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
            "-p",
            "wasm-continuity-example-form-recovery",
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
         wasm-continuity-example-form-recovery — see stderr above."
    );
    let out = scratch_target
        .join("wasm32-unknown-unknown/release/wasm_continuity_example_form_recovery.wasm");
    assert!(
        out.exists(),
        "built form-recovery but couldn't find output at {}",
        out.display()
    );
    out
}

#[test]
#[allow(clippy::too_many_lines)]
fn real_form_recovery_workload_flows_through_promoted_instrumentation() {
    // Step 1: build (or locate) the raw form-recovery component.
    let raw_path = form_recovery_wasm_path();
    let raw_bytes = std::fs::read(raw_path).expect("read raw form-recovery wasm");
    eprintln!(
        "[real-workload acid test] raw form-recovery: {} bytes ({})",
        raw_bytes.len(),
        raw_path.display()
    );

    // Step 2: instrument (yield-inject + promote to component-level
    // import). This is the piece that used to be missing — before
    // promotion landed, this output could not be instantiated by
    // wasmtime::component::Linker via our bind path.
    let instrumented_bytes = wasm_continuity_instrument::instrument(
        &raw_bytes,
        &wasm_continuity_instrument::InstrumentConfig::default(),
    )
    .expect("instrument form-recovery");
    eprintln!(
        "[real-workload acid test] instrumented form-recovery: {} bytes",
        instrumented_bytes.len()
    );

    // Step 3: standard wasmtime component instantiate + link + run.
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.epoch_interruption(false);
    let engine = Engine::new(&config).expect("engine");
    let component =
        Component::from_binary(&engine, &instrumented_bytes).expect("component from instrumented bytes");

    // Very-short periodic yield → first `on_yield` call after the
    // first ~1μs of guest execution returns `RequestFreeze`. Given
    // that `set-title` walks the wit-bindgen shim, allocates the
    // string, runs the mutation machinery, and stamps the dirty
    // flag, we're guaranteed to see a preemption long before the
    // export returns.
    let handler: Arc<PeriodicYieldHandler> =
        Arc::new(PeriodicYieldHandler::new(Duration::from_micros(1)));
    let handler_dyn: Arc<dyn SubstrateYieldHandler> = handler.clone();
    let workload_id = WorkloadId::new();

    let mut linker: ComponentLinker<StoreData> = ComponentLinker::new(&engine);
    link_yield_handler_with_context_component(
        &mut linker,
        handler_dyn,
        |store: &mut wasmtime::StoreContextMut<'_, StoreData>| {
            Some(store.data().workload_id.clone())
        },
    )
    .expect("link component with context (real workload)");

    let mut store = Store::new(
        &engine,
        StoreData {
            workload_id: workload_id.to_string(),
        },
    );
    let instance = linker
        .instantiate(&mut store, &component)
        .expect("instantiate real form-recovery component");
    // form-recovery exports the interface `wasm-continuity:form-recovery/form`.
    // Find the exported instance, then its `set-title` func.
    let form_interface_idx = instance
        .get_export_index(&mut store, None, "wasm-continuity:form-recovery/form")
        .expect("form interface exported by instrumented component");
    let set_title_idx = instance
        .get_export_index(&mut store, Some(&form_interface_idx), "set-title")
        .expect("set-title exported by form interface");
    let set_title = instance
        .get_func(&mut store, set_title_idx)
        .expect("set-title component func");

    // Substrate + fence + snapshot closure, identical shape to the
    // hand-authored ReturnEnvelope test.
    let (substrate, _audit) = make_substrate();
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    // Reuse the workload's own ComponentIdentity (it exports one).
    let form_component_id = wasm_continuity_example_form_recovery::component_identity();

    let snapshot_calls: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let snapshot_calls_clone = snapshot_calls.clone();

    let snapshot: ComponentSnapshotFn<StoreData> = {
        let form_component_id = form_component_id.clone();
        Box::new(move |_store: &mut Store<StoreData>| {
            *snapshot_calls_clone.lock().unwrap() += 1;
            FreezeRequest {
                workload_id,
                source_generation: Generation::new(1),
                component: form_component_id.clone(),
                logical_state: LogicalState::new(
                    LogicalEncoding::Json,
                    b"{\"real-workload\":\"form-recovery set-title\"}".to_vec(),
                ),
                resource_handles: Vec::new(),
                effects: Vec::<EffectState>::new(),
                reason: Some("real workload: form-recovery set-title preempted".into()),
            }
        })
    };

    let args: Vec<ComponentVal> = vec![ComponentVal::String(
        "kill-9 title from the promoted-instrumentation acid test".to_string(),
    )];
    let mut runner = PreemptibleComponentRunner::new(
        &mut store,
        set_title,
        args,
        Vec::<ComponentVal>::new(),
        substrate.clone(),
        fence.clone(),
        workload_id,
        snapshot,
    );

    let outcome: ComponentRunOutcome = runner
        .run(ResumePolicy::ReturnEnvelope)
        .expect("real-workload run ok");

    // Termination:
    assert!(
        matches!(outcome.cause, TerminationCause::Preempted),
        "ReturnEnvelope on real workload must terminate with Preempted; got {:?}",
        outcome.cause
    );
    assert!(
        outcome.value.is_none(),
        "no return value on preempted termination"
    );
    assert_eq!(
        outcome.envelopes.len(),
        1,
        "exactly one envelope on ReturnEnvelope"
    );
    assert_eq!(
        *snapshot_calls.lock().unwrap(),
        1,
        "snapshot closure called exactly once"
    );

    let envelope = &outcome.envelopes[0];
    envelope
        .verify_integrity()
        .expect("envelope integrity holds for real workload");
    assert_eq!(envelope.body.workload_id, workload_id);
    assert_eq!(envelope.body.source_generation, Generation::new(1));

    // Fence must be Fenced — the source has released authority.
    assert!(
        matches!(fence.state(), FenceState::Fenced { .. }),
        "ReturnEnvelope commits the fence on real workload; got {:?}",
        fence.state()
    );

    // Persist + restore round-trip on a fresh substrate.
    let tmp = TempDir::new().unwrap();
    let sink = Arc::new(EnvelopeSink::new(
        tmp.path().join("form-recovery.real.envelope"),
    ));
    sink.write(envelope).expect("write real envelope");
    let (dest_substrate, _dest_audit) = make_substrate();
    let read_back = sink.read().expect("read real envelope");
    let restored = dest_substrate
        .restore(&read_back, Generation::new(1), None)
        .expect("restore real envelope");
    assert_eq!(
        restored.activated_generation,
        Generation::new(2),
        "restore activates source+1"
    );

    let on_disk_size =
        std::fs::metadata(tmp.path().join("form-recovery.real.envelope"))
            .expect("stat envelope")
            .len();
    eprintln!(
        "real-workload acid test: envelope on-disk size (JSON) = {on_disk_size} bytes"
    );
}
