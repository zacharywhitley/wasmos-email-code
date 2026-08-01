//! End-to-end test for [`PreemptibleRunner`]: instrumented guest +
//! `PeriodicYieldHandler` + real `Substrate` + real `FenceGuard` +
//! typed-trap-driven freeze pipeline.
//!
//! Both [`ResumePolicy::ThawInPlace`] and [`ResumePolicy::ReturnEnvelope`]
//! are exercised. The workload is the same tight-loop counter used by
//! `yield_handler_e2e.rs` — it never returns voluntarily — so the only
//! way `run.call` can end is via the yield trap, and the only way the
//! test terminates is either the max-preemption safety cap
//! (`ThawInPlace`) or the `ReturnEnvelope` policy explicitly bailing on
//! the first envelope.
//!
//! Correctness claims exercised here:
//!
//! * The typed [`YieldPreemptionTrap`] survives round-trip through
//!   Wasmtime's error chain (i.e. `err.downcast_ref::<_>()` finds it).
//! * `ThawInPlace` re-enters the same instance and the guest resumes:
//!   the counter in linear memory keeps ticking across envelopes.
//! * `ReturnEnvelope` produces exactly one envelope, the run stops
//!   with `Preempted`, and the fence is left `Fenced` (source has
//!   released authority).
//! * Every envelope carries the same workload id the fence carries and
//!   verifies its integrity digest.
//! * `restore_latest` on a fresh substrate rebuilds the counter state
//!   from the envelope written to disk.

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, EffectState, Generation, LogicalEncoding, LogicalState,
    ProfileRegistry, WorkloadId,
};
use wasm_continuity_driver::{
    AuditSink, FreezeRequest, NoOpYieldHandler, PeriodicYieldHandler, Substrate,
    SubstrateYieldHandler, VecAuditSink, YieldPreemptionTrap,
};
use wasm_continuity_example_durable_continuation::EnvelopeSink;
use wasm_continuity_fencing::{FenceGuard, FenceState};
use wasm_continuity_instrument::{InstrumentConfig, instrument};
use wasm_continuity_preemption_wasmtime::{
    PreemptibleRunner, ResumePolicy, SnapshotFn, TerminationCause,
    link_yield_handler_with_context,
};
use wasmtime::{Config, Engine, Linker, Module, Store, Val};

/// Same shape as the guest in `yield_handler_e2e.rs` — a tight counter
/// loop that never returns.
const GUEST_WAT: &str = r#"
(module
  (memory (export "mem") 1)
  (func $bump
    ;; mem[0..4] += 1
    (i32.store
      (i32.const 0)
      (i32.add (i32.load (i32.const 0)) (i32.const 1))))
  (func (export "run")
    (loop $again
      (call $bump)
      (br $again))))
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

fn component() -> ComponentIdentity {
    ComponentIdentity {
        name: "tight-counter".into(),
        version: "0.0.1".into(),
        digest: ComponentDigest::blake3_of(b"tight-counter"),
    }
}

/// Build a fresh runtime setup for a `run(policy, ...)` call. Returns
/// (store, module, linker, workload_id, fence, substrate).
fn build_setup(
    interval: Duration,
) -> (
    Engine,
    Module,
    Arc<PeriodicYieldHandler>,
    WorkloadId,
) {
    let raw_wasm = wat::parse_str(GUEST_WAT).expect("parse WAT");
    let instrumented = instrument(&raw_wasm, &InstrumentConfig::default()).expect("instrument");

    let mut config = Config::new();
    // Explicit epoch-interruption OFF — the ONLY preemption in play is
    // the injected yield trap. Any observed run termination must come
    // from our machinery.
    config.epoch_interruption(false);
    let engine = Engine::new(&config).expect("engine");
    let module = Module::from_binary(&engine, &instrumented).expect("module");

    let handler = Arc::new(PeriodicYieldHandler::new(interval));
    let workload_id = WorkloadId::new();
    (engine, module, handler, workload_id)
}

/// Read the guest's counter (mem[0..4] LE).
fn read_counter(store: &mut Store<StoreData>, memory: wasmtime::Memory) -> u32 {
    let mut buf = [0u8; 4];
    memory.read(&mut *store, 0, &mut buf).expect("read counter");
    u32::from_le_bytes(buf)
}

// ---------------------------------------------------------------------------
// Test 1: ThawInPlace produces multiple envelopes and the guest keeps
// running across them.
// ---------------------------------------------------------------------------

#[test]
fn thaw_in_place_produces_multiple_envelopes_and_guest_keeps_running() {
    let (engine, module, handler, workload_id) = build_setup(Duration::from_millis(40));
    let handler_dyn: Arc<dyn SubstrateYieldHandler> = handler.clone();

    // Link the yield import with the context supplier that reads the
    // workload id off Store::data.
    let mut linker: Linker<StoreData> = Linker::new(&engine);
    link_yield_handler_with_context(
        &mut linker,
        handler_dyn,
        |caller: &mut wasmtime::Caller<'_, StoreData>| {
            Some(caller.data().workload_id.clone())
        },
    )
    .expect("link with context");

    let mut store = Store::new(
        &engine,
        StoreData {
            workload_id: workload_id.to_string(),
        },
    );
    let instance = linker
        .instantiate(&mut store, &module)
        .expect("instantiate");
    let run_func = instance.get_func(&mut store, "run").expect("run func");
    let memory = instance.get_memory(&mut store, "mem").expect("mem");

    // Substrate + audit + fence.
    let (substrate, _audit) = make_substrate();
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    // Track the running counter across snapshot calls so we can prove
    // progress is monotonically increasing.
    let observed_counters: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_clone = observed_counters.clone();

    // The snapshot closure: reads mem[0..4] and packages a
    // FreezeRequest carrying the counter as logical state.
    let component_id = component();
    let snapshot: SnapshotFn<StoreData> = {
        let component_id = component_id.clone();
        Box::new(move |store: &mut Store<StoreData>| {
            let counter = read_counter(store, memory);
            observed_clone.lock().unwrap().push(counter);
            FreezeRequest {
                workload_id,
                source_generation: Generation::new(1),
                component: component_id.clone(),
                logical_state: LogicalState::new(
                    LogicalEncoding::Json,
                    format!("{{\"counter\":{counter}}}").into_bytes(),
                ),
                resource_handles: Vec::new(),
                effects: Vec::<EffectState>::new(),
                reason: Some("thaw-in-place e2e".into()),
            }
        })
    };

    let mut runner = PreemptibleRunner::new(
        &mut store,
        run_func,
        Vec::<Val>::new(),
        Vec::<Val>::new(),
        substrate.clone(),
        fence.clone(),
        workload_id,
        snapshot,
    )
    .with_max_preemptions(3);

    let outcome = runner.run(ResumePolicy::ThawInPlace).expect("run ok");

    // Termination: safety cap.
    match outcome.cause {
        TerminationCause::MaxPreemptionsReached { count } => {
            assert_eq!(count, 3, "the cap was 3 — the runner must not overshoot");
        }
        other => panic!("expected MaxPreemptionsReached, got {other:?}"),
    }

    // Three envelopes: the number of preemptions the cap allowed.
    assert_eq!(outcome.envelopes.len(), 3, "one envelope per preemption");

    // Every envelope is valid.
    for (i, env) in outcome.envelopes.iter().enumerate() {
        env.verify_integrity()
            .unwrap_or_else(|e| panic!("envelope #{i} integrity: {e}"));
        assert_eq!(env.body.workload_id, workload_id, "envelope #{i} workload_id");
        assert_eq!(
            env.body.source_generation,
            Generation::new(1),
            "envelope #{i} generation"
        );
    }

    // Progress: the counter observed at each envelope is strictly
    // greater than the previous — proves the guest kept running
    // between preemptions.
    let counters = observed_counters.lock().unwrap().clone();
    assert_eq!(counters.len(), 3);
    for w in counters.windows(2) {
        assert!(
            w[1] > w[0],
            "counter must strictly increase across ThawInPlace preemptions; got {counters:?}"
        );
    }
    assert!(
        counters[0] > 0,
        "first envelope must have observed a non-trivial counter; got {counters:?}"
    );

    // Fence must be back to Active (thaw-in-place semantics) after the
    // last abort_freeze — the workload keeps authority.
    assert!(
        matches!(fence.state(), FenceState::Active { .. }),
        "ThawInPlace leaves the fence Active; got {:?}",
        fence.state()
    );
}

// ---------------------------------------------------------------------------
// Test 2: ReturnEnvelope produces exactly one envelope, terminates with
// Preempted, envelope round-trips through restore on a fresh instance.
// ---------------------------------------------------------------------------

#[test]
fn return_envelope_produces_one_envelope_and_survives_disk_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let sink = Arc::new(EnvelopeSink::new(tmp.path().join("checkpoint.envelope")));

    let (engine, module, handler, workload_id) = build_setup(Duration::from_millis(40));
    let handler_dyn: Arc<dyn SubstrateYieldHandler> = handler.clone();

    let mut linker: Linker<StoreData> = Linker::new(&engine);
    link_yield_handler_with_context(
        &mut linker,
        handler_dyn,
        |caller: &mut wasmtime::Caller<'_, StoreData>| {
            Some(caller.data().workload_id.clone())
        },
    )
    .expect("link with context");

    let mut store = Store::new(
        &engine,
        StoreData {
            workload_id: workload_id.to_string(),
        },
    );
    let instance = linker
        .instantiate(&mut store, &module)
        .expect("instantiate");
    let run_func = instance.get_func(&mut store, "run").expect("run func");
    let memory = instance.get_memory(&mut store, "mem").expect("mem");

    let (substrate, _audit) = make_substrate();
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    let component_id = component();
    let observed_counter: Arc<Mutex<u32>> = Arc::new(Mutex::new(0));
    let observed_counter_clone = observed_counter.clone();

    let snapshot: SnapshotFn<StoreData> = {
        let component_id = component_id.clone();
        Box::new(move |store: &mut Store<StoreData>| {
            let counter = read_counter(store, memory);
            *observed_counter_clone.lock().unwrap() = counter;
            FreezeRequest {
                workload_id,
                source_generation: Generation::new(1),
                component: component_id.clone(),
                logical_state: LogicalState::new(
                    LogicalEncoding::Json,
                    format!("{{\"counter\":{counter}}}").into_bytes(),
                ),
                resource_handles: Vec::new(),
                effects: Vec::<EffectState>::new(),
                reason: Some("return-envelope e2e".into()),
            }
        })
    };

    let mut runner = PreemptibleRunner::new(
        &mut store,
        run_func,
        Vec::<Val>::new(),
        Vec::<Val>::new(),
        substrate.clone(),
        fence.clone(),
        workload_id,
        snapshot,
    );

    let outcome = runner.run(ResumePolicy::ReturnEnvelope).expect("run ok");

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
    assert_eq!(outcome.envelopes.len(), 1, "exactly one envelope on ReturnEnvelope");

    let envelope = &outcome.envelopes[0];
    envelope.verify_integrity().expect("envelope integrity");
    assert_eq!(envelope.body.workload_id, workload_id);

    let observed = *observed_counter.lock().unwrap();
    assert!(
        observed > 0,
        "snapshot must have seen a non-trivial counter; got {observed}"
    );

    // Fence must be Fenced — the source has released authority.
    assert!(
        matches!(fence.state(), FenceState::Fenced { .. }),
        "ReturnEnvelope commits the fence; got {:?}",
        fence.state()
    );

    // Persist to disk.
    sink.write(envelope).expect("write envelope");

    // Fresh substrate + fence on a hypothetical destination — read the
    // envelope back, restore, decode the counter. This is the shape a
    // real "rebuild elsewhere" flow takes.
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
    // Decode the logical state carried in the envelope and confirm it
    // matches what the snapshot closure saw.
    let logical_bytes = &read_back.body.logical_state.bytes;
    let decoded_text = std::str::from_utf8(logical_bytes).expect("utf8 logical state");
    let expected = format!("{{\"counter\":{observed}}}");
    assert_eq!(
        decoded_text, expected,
        "envelope's logical_state must carry the same counter the snapshot observed"
    );
}

// ---------------------------------------------------------------------------
// Test 3: Confirm the typed trap is downcast-visible on a raw
// func.call. This is the invariant the runner depends on.
// ---------------------------------------------------------------------------

#[test]
fn yield_preemption_trap_is_downcastable_on_wasmtime_error() {
    let raw_wasm = wat::parse_str(GUEST_WAT).expect("parse WAT");
    let instrumented = instrument(&raw_wasm, &InstrumentConfig::default()).expect("instrument");

    let mut config = Config::new();
    config.epoch_interruption(false);
    let engine = Engine::new(&config).expect("engine");
    let module = Module::from_binary(&engine, &instrumented).expect("module");

    let handler = Arc::new(PeriodicYieldHandler::new(Duration::from_millis(30)));
    let handler_dyn: Arc<dyn SubstrateYieldHandler> = handler.clone();

    let mut linker: Linker<StoreData> = Linker::new(&engine);
    link_yield_handler_with_context(
        &mut linker,
        handler_dyn,
        |caller: &mut wasmtime::Caller<'_, StoreData>| {
            Some(caller.data().workload_id.clone())
        },
    )
    .expect("link with context");

    let workload_id = "wl-typed-trap-test".to_string();
    let mut store = Store::new(
        &engine,
        StoreData {
            workload_id: workload_id.clone(),
        },
    );
    let instance = linker
        .instantiate(&mut store, &module)
        .expect("instantiate");
    let run = instance
        .get_typed_func::<(), ()>(&mut store, "run")
        .expect("run");
    let err = run.call(&mut store, ()).expect_err("must trap");

    let trap = err
        .downcast_ref::<YieldPreemptionTrap>()
        .expect("typed YieldPreemptionTrap must survive Wasmtime error propagation");
    assert_eq!(
        trap.workload_id, workload_id,
        "trap must carry the workload id the context supplier returned"
    );
}

// ---------------------------------------------------------------------------
// Test 4: NoOp handler → NormalReturn. Proves the runner reports a
// clean guest completion path when preemption never fires. (Uses a
// bounded guest so the loop actually terminates.)
// ---------------------------------------------------------------------------

const BOUNDED_GUEST_WAT: &str = r#"
(module
  (memory (export "mem") 1)
  (func (export "run")
    (local $i i32)
    (local.set $i (i32.const 500))
    (loop $again
      (i32.store
        (i32.const 0)
        (i32.add (i32.load (i32.const 0)) (i32.const 1)))
      (local.set $i (i32.sub (local.get $i) (i32.const 1)))
      (br_if $again (i32.gt_s (local.get $i) (i32.const 0))))))
"#;

#[test]
fn no_op_handler_lets_bounded_guest_run_to_completion() {
    let raw_wasm = wat::parse_str(BOUNDED_GUEST_WAT).expect("parse WAT");
    let instrumented = instrument(&raw_wasm, &InstrumentConfig::default()).expect("instrument");

    let mut config = Config::new();
    config.epoch_interruption(false);
    let engine = Engine::new(&config).expect("engine");
    let module = Module::from_binary(&engine, &instrumented).expect("module");

    let handler_dyn: Arc<dyn SubstrateYieldHandler> = Arc::new(NoOpYieldHandler);

    let mut linker: Linker<StoreData> = Linker::new(&engine);
    link_yield_handler_with_context(
        &mut linker,
        handler_dyn,
        |caller: &mut wasmtime::Caller<'_, StoreData>| {
            Some(caller.data().workload_id.clone())
        },
    )
    .expect("link with context");

    let workload_id = WorkloadId::new();
    let mut store = Store::new(
        &engine,
        StoreData {
            workload_id: workload_id.to_string(),
        },
    );
    let instance = linker
        .instantiate(&mut store, &module)
        .expect("instantiate");
    let run_func = instance.get_func(&mut store, "run").expect("run func");
    let memory = instance.get_memory(&mut store, "mem").expect("mem");

    let (substrate, _audit) = make_substrate();
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    let component_id = component();
    let snapshot: SnapshotFn<StoreData> = {
        let component_id = component_id.clone();
        Box::new(move |store: &mut Store<StoreData>| FreezeRequest {
            workload_id,
            source_generation: Generation::new(1),
            component: component_id.clone(),
            logical_state: LogicalState::new(
                LogicalEncoding::Json,
                format!("{{\"counter\":{}}}", read_counter(store, memory)).into_bytes(),
            ),
            resource_handles: Vec::new(),
            effects: Vec::<EffectState>::new(),
            reason: None,
        })
    };

    let mut runner = PreemptibleRunner::new(
        &mut store,
        run_func,
        Vec::<Val>::new(),
        Vec::<Val>::new(),
        substrate.clone(),
        fence.clone(),
        workload_id,
        snapshot,
    );

    let outcome = runner.run(ResumePolicy::ThawInPlace).expect("run ok");

    assert!(
        matches!(outcome.cause, TerminationCause::NormalReturn),
        "NoOp handler + bounded guest → NormalReturn; got {:?}",
        outcome.cause
    );
    assert!(outcome.envelopes.is_empty(), "no preemption → no envelopes");

    // Verify the guest actually ran to completion by reading the counter.
    let final_counter = read_counter(&mut store, memory);
    assert_eq!(
        final_counter, 500,
        "the bounded guest ran to completion; counter should be 500 (got {final_counter})"
    );

    // Fence must still be Active — no freeze occurred.
    assert!(
        matches!(fence.state(), FenceState::Active { .. }),
        "no freeze → fence stays Active; got {:?}",
        fence.state()
    );
}
