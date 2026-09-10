//! Phase 6.10 D1 Session 2 — cooperative-preemption end-to-end
//! against the wasmtime edge adapter. Mirrors the v48 adapter's
//! `preemption.rs` test suite — the two adapters share the same
//! primitive impl by design; the differential-testing harness
//! validates that assumption.
//!
//! Builds an inline WIT/WAT component that imports a yield
//! function, calls it N times during an export invocation, then
//! drives it through `Instance::install_preemption_handler` +
//! `call_export_preemptible` under three handler shapes:
//!
//!  1. `AlwaysContinue` — expect `PreemptionOutcome::Completed`.
//!  2. `FreezeAfterN` — expect `PreemptionOutcome::Preempted`.
//!  3. A guest that traps for a non-preemption reason — expect
//!     `PreemptionOutcome::Trapped(err)`.
//!
//! Also covers the negative capability-negotiation paths:
//!
//!  4. Instantiate WITHOUT a preemption slot; `install_...`
//!     returns `CapabilityUnavailable`.
//!  5. Same instance; `call_export_preemptible` returns
//!     `CapabilityUnavailable`.
//!  6. Instantiate WITH a slot; `install_preemption_handler`
//!     with a wrong (module, name) returns `RuntimeError::msg`
//!     naming the mismatch.
//!
//! The WAT is inline via `wat::parse_str`. The component
//! imports an instance `demo:yield/hook` with an exported
//! `yield` function (bound by
//! `install_preemption_handler("demo:yield/hook", "yield",
//! ...)`) and exports two root-level functions: `count(iters:
//! u32) -> u32` that yields `iters` times before returning,
//! and `trap` that yields once then hits `unreachable`.
//! Callers reach them via `call_export("count", ...)` /
//! `call_export("trap", ...)`.
//!
//! Note: this is a wasmtime-v48-adapter integration test, not a
//! `wasmos-runtime-conformance` check. Conformance additions
//! land in Session 3 once the shape is validated cross-adapter.

use wasmos_runtime_api::preemption::{AlwaysContinue, FreezeAfterN, PreemptionOutcome};
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, PreemptionHandler, Runtime, RuntimeConfig, RuntimeError,
    Value, YieldDecision,
};
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;

/// A component whose export calls its imported `yield` fn N
/// times. Signature is `count(iters: u32) -> u32` — returns
/// `iters` after each yield-and-continue cycle. Encoded as a
/// component-model component via `wat::parse_str`; the WAT is
/// small and easy to audit.
///
/// The imported yield fn is bound to
/// `("demo:yield/hook", "yield")`; the exported count fn is
/// reached via `Instance::call_export("count",
/// &[Value::U32(...)])`.
fn yield_component_wat() -> String {
    r#"
(component
  (import "demo:yield/hook" (instance $hook
    (export "yield" (func))))

  (core module $m
    (import "demo:yield/hook" "yield" (func $yield))
    (func (export "count") (param $iters i32) (result i32)
      (local $i i32)
      (local.set $i (i32.const 0))
      (block $done
        (loop $l
          (br_if $done (i32.ge_s (local.get $i) (local.get $iters)))
          (call $yield)
          (local.set $i (i32.add (local.get $i) (i32.const 1)))
          (br $l)))
      (local.get $iters)))

  (core func $yield_lowered (canon lower (func $hook "yield")))
  (core instance $mi (instantiate $m
    (with "demo:yield/hook" (instance
      (export "yield" (func $yield_lowered))))))

  (func (export "count") (param "iters" u32) (result u32)
    (canon lift (core func $mi "count")))
)
    "#
    .to_string()
}

/// A component that traps for a non-preemption reason: its
/// export executes `unreachable`. Used to validate
/// `PreemptionOutcome::Trapped` — distinct from `Preempted`
/// even when the instance IS preemption-enabled.
fn trap_component_wat() -> String {
    r#"
(component
  (import "demo:yield/hook" (instance $hook
    (export "yield" (func))))

  (core module $m
    (import "demo:yield/hook" "yield" (func $yield))
    (func (export "trap")
      (call $yield)
      unreachable))

  (core func $yield_lowered (canon lower (func $hook "yield")))
  (core instance $mi (instantiate $m
    (with "demo:yield/hook" (instance
      (export "yield" (func $yield_lowered))))))

  (func (export "trap") (canon lift (core func $mi "trap")))
)
    "#
    .to_string()
}

async fn compile_and_instantiate(
    wat: &str,
    with_preemption: bool,
) -> (WasmtimeEdgeRuntime, wasmos_runtime_api::Instance) {
    let rt = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("construct");
    let wasm = wat::parse_str(wat).expect("wat parse");
    let compiled = rt
        .compile_component(
            ComponentSource::Bytes {
                bytes: wasm.into(),
                name: Some("preemption-test".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile_component");
    let mut ctx = ExecutionContext::new();
    if with_preemption {
        ctx = ctx.with_preemption_slot("demo:yield/hook", "yield");
    }
    let instance = rt.instantiate(&compiled, ctx).await.expect("instantiate");
    (rt, instance)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_continue_completes_the_call() {
    let (_rt, mut instance) = compile_and_instantiate(&yield_component_wat(), true).await;
    instance
        .install_preemption_handler("demo:yield/hook", "yield", AlwaysContinue)
        .await
        .expect("install");
    let out = instance
        .call_export_preemptible("count", &[Value::U32(5)])
        .await
        .expect("call");
    match out {
        PreemptionOutcome::Completed(values) => {
            assert_eq!(values, vec![Value::U32(5)]);
        }
        other => panic!("expected Completed([U32(5)]), got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn freeze_after_n_yields_preempted() {
    let (_rt, mut instance) = compile_and_instantiate(&yield_component_wat(), true).await;
    instance
        .install_preemption_handler("demo:yield/hook", "yield", FreezeAfterN::new(3))
        .await
        .expect("install");
    // Guest yields 10 times; handler freezes on the 4th yield
    // (n=3 continues, then freeze).
    let out = instance
        .call_export_preemptible("count", &[Value::U32(10)])
        .await
        .expect("call");
    match out {
        PreemptionOutcome::Preempted => {}
        other => panic!("expected Preempted, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_preemption_trap_yields_trapped_outcome() {
    let (_rt, mut instance) = compile_and_instantiate(&trap_component_wat(), true).await;
    instance
        .install_preemption_handler("demo:yield/hook", "yield", AlwaysContinue)
        .await
        .expect("install");
    let out = instance
        .call_export_preemptible("trap", &[])
        .await
        .expect("call");
    match out {
        PreemptionOutcome::Trapped(err) => {
            // The guest's unreachable surfaces as an Internal
            // error via the adapter's usual trap-mapping. Any
            // non-empty message is fine — the point is
            // distinguishing Trapped from Preempted (which
            // would carry no error at all).
            let msg = err.to_string();
            assert!(
                !msg.is_empty(),
                "trap message must be non-empty; got: {msg:?}"
            );
        }
        other => panic!("expected Trapped(err), got {other:?}"),
    }
}

/// Handler that installs, records the yield count, and returns
/// Continue always — used to prove the trampoline actually
/// invoked the installed handler (not silently continued via
/// the no-handler-installed default path).
struct CountingContinue {
    count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl PreemptionHandler for CountingContinue {
    fn on_yield(&mut self) -> YieldDecision {
        self.count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        YieldDecision::Continue
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handler_actually_fires_per_yield() {
    let (_rt, mut instance) = compile_and_instantiate(&yield_component_wat(), true).await;
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    instance
        .install_preemption_handler(
            "demo:yield/hook",
            "yield",
            CountingContinue {
                count: count.clone(),
            },
        )
        .await
        .expect("install");
    instance
        .call_export_preemptible("count", &[Value::U32(7)])
        .await
        .expect("call");
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 7);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_without_slot_is_capability_unavailable() {
    let (_rt, mut instance) = compile_and_instantiate(&yield_component_wat(), false).await;
    let err = instance
        .install_preemption_handler("demo:yield/hook", "yield", AlwaysContinue)
        .await
        .expect_err("install without slot should fail");
    match err {
        RuntimeError::CapabilityUnavailable(_) => {}
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_preemptible_without_slot_is_capability_unavailable() {
    let (_rt, mut instance) = compile_and_instantiate(&yield_component_wat(), false).await;
    let err = instance
        .call_export_preemptible("count", &[Value::U32(1)])
        .await
        .expect_err("call_preemptible without slot should fail");
    match err {
        RuntimeError::CapabilityUnavailable(_) => {}
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_with_wrong_module_or_name_is_mismatch_error() {
    let (_rt, mut instance) = compile_and_instantiate(&yield_component_wat(), true).await;
    let err = instance
        .install_preemption_handler("wrong:module", "yield", AlwaysContinue)
        .await
        .expect_err("wrong module should fail");
    assert!(
        err.to_string().contains("does not match"),
        "expected mismatch message; got {err}"
    );
    let err = instance
        .install_preemption_handler("demo:yield/hook", "wrong-name", AlwaysContinue)
        .await
        .expect_err("wrong name should fail");
    assert!(
        err.to_string().contains("does not match"),
        "expected mismatch message; got {err}"
    );
}
