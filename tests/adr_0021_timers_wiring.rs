//! ADR-0021 Slice C.2b smoke test — end-to-end proof that
//! `wasmos:host/timers/monotonic-now-nanos` invoked from a real
//! wasm-guest instantiated through the component manager's fresh
//! linker reaches the runtime's host handler and returns a real
//! monotonic reading.
//!
//! Scope: the *linker wiring*. The point is not to exercise the
//! CALL surface end-to-end (that's covered by
//! `crates/wasmos-component-manager/tests/component_manager_sql.rs`);
//! the point is to prove that
//! [`wasmos_component_manager::LinkerBuilder`] + the runtime's
//! [`wasmos_runtime::component_manager_boot::RuntimeLinkerBuilder`]
//! actually populate the sub-store's `Linker<HostState>` with the
//! Layer-1 `wasmos:host/timers` interface — so a component that
//! imports `monotonic-now-nanos` (a) instantiates cleanly, and (b)
//! sees a non-zero return value when its export chases the import
//! through canon lower.
//!
//! The test drives `instantiate_component_async` directly rather
//! than routing through the sync `wasmos.components.instantiate`
//! CALL surface — `monotonic-now-nanos` is registered on the
//! linker via wasmtime's async `func_wrap_async` path (its Host
//! trait method is `async fn` per the runtime's `bindgen!` block),
//! so calling the guest export must go through `.call_async`. The
//! CM's own CALL surface stays sync (see the ADR-0021 loader docs);
//! this test exercises the same builder that CALL surface would
//! use, via the async sibling helper the loader exposes for guests
//! whose start section (or exports) touch async imports.
//!
//! Per ADR-0021 §Rollout §C.2b: "instantiates a component
//! importing `wasmos:host/timers/monotonic-now-nanos` and observes
//! a real call."

#![allow(deprecated)]

use std::sync::Arc;

use wasmos_component_manager::{
    instantiate_component_async, ComponentManager, Config as CmConfig, LinkerBuilder,
};
use wasmos_runtime::component_manager_boot::RuntimeLinkerBuilder;
use wasmos_runtime::HostState;

use wasmtime::component::{Component, Val};

/// A minimal WAT component that imports
/// `wasmos:host/timers@0.1.0.monotonic-now-nanos` and exports a
/// `run: func() -> u64` that just chases the import through canon
/// lower and returns the result verbatim.
///
/// Same shape as `phase1.rs`'s
/// `phase3_8_component_can_import_wasi_p2_random` fixture, retargeted
/// at `wasmos:host/timers@0.1.0`. Kept as inline WAT (rather than a
/// `.wasm` fixture on disk) so the test has no build-time
/// dependency and the shape stays visible next to its assertions.
const RUN_MONOTONIC_WAT: &str = r#"
    (component
        (import "wasmos:host/timers@0.1.0" (instance $t
            (export "monotonic-now-nanos" (func (result u64)))
        ))
        (core func $now_lower (canon lower (func $t "monotonic-now-nanos")))
        (core module $m
            (import "host" "monotonic-now-nanos" (func $now (result i64)))
            (func (export "run") (result i64) call $now))
        (core instance $mi (instantiate $m
            (with "host" (instance (export "monotonic-now-nanos" (func $now_lower))))
        ))
        (func (export "run") (result u64)
            (canon lift (core func $mi "run")))
    )
"#;

/// End-to-end: build a `ComponentManager<HostState>` wired to
/// `RuntimeLinkerBuilder`, compile the timers-importing component
/// against its engine, instantiate through the loader's async
/// helper (which threads the same builder through the fresh
/// `Linker<HostState>`), and call `run` — asserting the returned
/// monotonic reading is non-zero.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instantiate_and_call_monotonic_now_nanos_returns_real_value() {
    // Construct the CM via the ADR-0021 C.2b public constructor.
    // No audit, no metrics, no idle sweeper — the smallest wiring
    // that exercises the linker path.
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let cm: ComponentManager<HostState> =
        ComponentManager::<HostState>::new_with_linker(
            CmConfig::default(),
            Arc::clone(&builder),
        )
        .expect("component-manager engine construction infallible in practice");

    // Compile the wat fixture against the CM's own engine so the
    // resulting `Component` is compatible with the store the loader
    // will build. `Component::from_binary` takes the raw bytes
    // `wat::parse_str` hands back.
    let bytes = wat::parse_str(RUN_MONOTONIC_WAT).expect("wat parses");
    let compiled =
        Component::from_binary(cm.engine(), &bytes).expect("component compiles");

    // Instantiate via the async loader helper — the runtime's
    // `wasmos:host/timers` Host impl is `async fn` per the
    // runtime's `bindgen!` block (`wasmos:host/timers@0.1.0: async`
    // in its imports table), so the store must be driven via
    // `instantiate_async` / `.call_async` to reach it. The sync
    // sibling `instantiate_component` also works for start-clean
    // components, but we route through the async helper here so
    // the same code path any real Layer-1 export invocation takes
    // is exercised end-to-end.
    let live = instantiate_component_async(cm.engine(), &compiled, builder.as_ref())
        .await
        .expect("instantiate — RuntimeLinkerBuilder must register wasmos:host/timers");

    // Grab the `run` export and drive it under `.call_async` so
    // wasmtime awaits the async Host method sitting behind
    // `monotonic-now-nanos`. `Arc<Mutex<Store>>` — take a lock on
    // the store for the duration of the export call (the CM's
    // CALL surface takes the same lock in the future when the
    // invoke procedure lands per ADR-0010 Slice-D).
    // ADR-0010 §Slice D.4.a — InstantiateResult is now an enum;
    // extract the Native variant's Arc<Mutex<Store>> + Instance
    // (async instantiate always produces Native on the wasmtime
    // path).
    let (store_arc, run_instance) = live
        .as_native()
        .expect("instantiate_component_async always returns Native variant");
    let mut store = store_arc.lock().expect("store mutex not poisoned");
    let run = run_instance
        .get_func(&mut *store, "run")
        .expect("component must export `run`");

    // Call twice with a sleep in between: the runtime's monotonic
    // clock uses a process-wide `OnceLock<Instant>` that is
    // initialised on the very first observation, so the *first*
    // reading is effectively zero elapsed (nanosecond-scale) and
    // an assertion of `> 0` is only guarded if the epoch was
    // already primed by another test in the same process. Two
    // reads bracketing a real sleep prove the wiring end-to-end
    // regardless of process ordering: (a) each call returns a u64
    // (proves the wasm→host→wasm round-trip landed cleanly), and
    // (b) the second reading is strictly greater than the first
    // by at least the sleep interval (proves the value actually
    // came from the runtime's monotonic clock, not a stub).
    let mut out = vec![Val::U64(0)];
    run.call_async(&mut *store, &[], &mut out)
        .await
        .expect("call run() — first monotonic-now-nanos");
    let first = match &out[0] {
        Val::U64(v) => *v,
        other => panic!("run() must return u64, got {other:?}"),
    };

    // Sleep long enough that even a coarse monotonic clock sees
    // the delta (10ms = 10_000_000 ns is safely above any
    // wall-clock rounding threshold on macOS / Linux / Windows).
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    let mut out2 = vec![Val::U64(0)];
    run.call_async(&mut *store, &[], &mut out2)
        .await
        .expect("call run() — second monotonic-now-nanos");
    let second = match &out2[0] {
        Val::U64(v) => *v,
        other => panic!("run() must return u64, got {other:?}"),
    };

    assert!(
        second > first,
        "monotonic clock must advance between reads; got first={first}, second={second}"
    );
    assert!(
        second - first >= 5_000_000,
        "clock must advance by at least the ~10ms sleep; got delta={} ns",
        second - first
    );
}

/// ADR-0021 §Rollout §C.2c — verify a second Layer-1 cap
/// (`wasmos:host/invocation-context`) also resolves through the
/// same `RuntimeLinkerBuilder`. Chosen because it is a sync-only
/// interface (no `bindgen!` async marker) with a well-defined
/// empty-scope fallback per ADR-0018 §Fallback shape, so the test
/// needs no async runtime and no `HostState::bind_invocation_scope`
/// setup — instantiate + call is the whole exercise.
///
/// Proves C.2c actually enlarged the surface: on C.2b's timers-only
/// wiring this instantiation would have failed with an unresolved-
/// import error identical to `null_linker_builder_leaves_timers_...`.
#[test]
fn instantiate_invocation_context_importing_component_after_c2c_wire() {
    // Import + re-export invocation-context.current — the current()
    // fn returns a context record; guest-side we just have to
    // resolve the import for instantiation to succeed. A minimal
    // component that imports the interface but never actually calls
    // any of its funcs is enough to prove the linker registered it
    // (wasmtime resolves import bindings at instantiate time, not
    // at first call).
    const IMPORT_ONLY_WAT: &str = r#"
        (component
            (import "wasmos:host/invocation-context@0.1.0" (instance $ic))
        )
    "#;
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let cm: ComponentManager<HostState> =
        ComponentManager::<HostState>::new_with_linker(
            CmConfig::default(),
            Arc::clone(&builder),
        )
        .expect("component-manager engine construction infallible in practice");
    let bytes = wat::parse_str(IMPORT_ONLY_WAT).expect("wat parses");
    let compiled =
        Component::from_binary(cm.engine(), &bytes).expect("component compiles");
    // Sync loader helper — invocation-context is not async-marked
    // in the runtime's `bindgen!` block, so `instantiate` (not
    // `instantiate_async`) is the right path.
    let _live =
        wasmos_component_manager::instantiate_component(cm.engine(), &compiled, builder.as_ref())
            .expect("instantiate — C.2c must register wasmos:host/invocation-context");
}

/// Sanity: the reverse assertion — with a component that imports
/// `wasmos:host/timers` but the CM wired to a *no-op* linker
/// (`NullLinkerBuilder<()>` via `ComponentManager::default()`),
/// instantiation must fail with an unresolved-import error. Proves
/// the smoke test above is actually observing the wiring, not
/// something the empty-linker path would also succeed at.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn null_linker_builder_leaves_timers_import_unresolved() {
    let cm = ComponentManager::<()>::default();
    let bytes = wat::parse_str(RUN_MONOTONIC_WAT).expect("wat parses");
    let compiled =
        Component::from_binary(cm.engine(), &bytes).expect("component compiles");
    let null_builder = wasmos_component_manager::NullLinkerBuilder::<()>::new();
    let err = instantiate_component_async(cm.engine(), &compiled, &null_builder)
        .await
        .expect_err("empty linker must fail to resolve wasmos:host/timers");
    let msg = format!("{err}");
    assert!(
        msg.contains("wasmos:host/timers") || msg.contains("monotonic-now-nanos"),
        "error must identify the missing import; got: {msg}",
    );
}
