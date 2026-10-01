//! Foundational-correctness follow-up (2026-09-22) — regression test for
//! the wasmos gap discovered during ducklink's ExtensionManager
//! migration (Path B follow-up #2, step 4 landing `46fb1ba6`,
//! naming-fix `a43901bd`).
//!
//! ## Gap
//!
//! `SyncInstance::call_export_reentrant` (wasmtime sync `Func::call`)
//! fails with "store configuration requires that `*_async` functions
//! are used instead" when invoked on an instance produced by
//! `WasmtimeV48Runtime::from_engine(existing_engine, ...)` with any
//! host import — even when the caller sets
//! `wasm_component_model_async(false)` explicitly on the engine's
//! `wasmtime::Config`.
//!
//! Root cause: wasmos's async wire (`add_to_linker_async`,
//! `func_new_async`) makes the InstancePre's asyncness `Yes` because
//! at least one linker-registered method is async. Wasmtime then
//! flips the store's `async_required` flag at instantiate time, and
//! sync `Func::call` is refused thereafter.
//!
//! ## Fix
//!
//! Added `RuntimeConfig::sync_dispatch: bool` (fix shape A). When
//! `true`, `Runtime::instantiate` wires WASI via
//! `add_to_linker_sync`, wasi-http via
//! `add_only_http_to_linker_sync`, host imports via wasmtime's sync
//! `func_new` (async trait bodies polled via
//! `futures::executor::block_on`), and instantiates via
//! `linker.instantiate` (sync). The produced instance's store has
//! `async_required = false`, and both `Instance::call_export`
//! (sync `Func::call`) and `SyncInstance::call_export_reentrant`
//! succeed on it.
//!
//! ## What this test locks
//!
//! - `sync_dispatch = true` + a component with a host import
//!   instantiates cleanly through a `from_engine`-wrapped runtime.
//! - `SyncInstance::call_export_reentrant` dispatches an export that
//!   invokes the host import, returning the correct value.
//! - The default (`sync_dispatch = false`) still uses the async wire.
//!   (Verified indirectly — this test only asserts the sync path
//!   works; the async default is exercised across the existing
//!   suite.)
//!
//! ## P2 Slice 6 note (2026-10-01)
//!
//! All four pre-existing tests still name `.with_sync_dispatch(true)`
//! on their `RuntimeConfig` for exact-shape regression coverage of
//! the ORIGINAL fix. Slice 2's auto-derive makes that explicit opt-in
//! redundant for these cases (every host import is register_sync),
//! and the new `host_imports_all_sync_auto_derives_sync_wire` test
//! locks the auto-derive path. The pre-existing tests are preserved
//! AS-IS to prove the explicit opt-in continues to work through the
//! deprecation window.

#![cfg(feature = "sync-facade")]

use std::sync::Mutex;

use bytes::Bytes;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, ExecutionContext, HostCallContext, HostImports, HttpRequest,
    RuntimeConfig, RuntimeError, RuntimeResult, SyncHostCall, Value,
};
use wasmos_runtime_wasmtime_v48::{SyncRuntime, WasmtimeV48Runtime};
use wasmtime::{Config, Engine};

/// Guest component with a host import — the shape that reproduced
/// the failure on ducklink's extension load path. The guest imports
/// `example:target/host.reenter(u32) -> u32` and exports
/// `outer(u32) -> u32` that calls the host with its argument. Same
/// shape as the TARGET component in `cross_instance_sync_reentry.rs`.
const TARGET_WAT: &str = r#"
(component
  (import "example:target/host"
    (instance $host
      (export "reenter" (func (param "v" u32) (result u32)))))

  (core module $shim
    (import "" "reenter" (func $reenter (param i32) (result i32)))
    (func (export "outer") (param i32) (result i32)
      local.get 0
      call $reenter))

  (core func $reenter (canon lower (func $host "reenter")))
  (core instance $inst (instantiate $shim
    (with "" (instance
      (export "reenter" (func $reenter))))))

  (func (export "outer") (param "v" u32) (result u32)
    (canon lift (core func $inst "outer"))))
"#;

struct DoublingHandler;

impl SyncHostCall for DoublingHandler {
    fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        assert_eq!(method, "reenter");
        let v = match args.as_slice() {
            [Value::U32(n)] => *n,
            other => panic!("reenter expected [U32(_)], got {other:?}"),
        };
        Ok(vec![Value::U32(v.saturating_mul(2))])
    }
}

/// Build a sync `wasmtime::Engine` the shape ducklink builds via
/// `ducklink_runtime::build_engine`: pure sync, no
/// `wasm_component_model_async`, no `async_support`, no fuel /
/// epoch. The wasmos adapter must accept this engine through
/// `from_engine` and still produce an instance that supports sync
/// `Func::call` when `RuntimeConfig::sync_dispatch = true`.
fn build_ducklink_style_engine() -> Engine {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    // No cfg.wasm_component_model_async(_) — mirrors ducklink's
    // build_engine, which never touches this knob. The wasmos
    // adapter's sync-dispatch wire must not require it either.
    Engine::new(&cfg).expect("wasmtime::Engine::new")
}

/// The load-bearing regression: `from_engine` + `sync_dispatch = true`
/// + a component with a host import lets
/// `SyncInstance::call_export_reentrant` succeed.
///
/// Before the fix, this test fails at `call_export_reentrant` with
/// "store configuration requires that `*_async` functions are used
/// instead" (wasmtime's `validate_sync_call` refusing sync
/// `Func::call` on an async-required store).
#[test]
fn from_engine_sync_dispatch_supports_call_export_reentrant() {
    let engine = build_ducklink_style_engine();

    let runtime = WasmtimeV48Runtime::from_engine(
        engine,
        RuntimeConfig::default()
            // Ducklink's ducklink-style engine has no fuel counter;
            // wasmos would trap on `Store::set_fuel` at instantiate
            // if we left `consume_fuel = true`.
            .with_consume_fuel(false)
            .with_sync_dispatch(true),
    )
    .expect("WasmtimeV48Runtime::from_engine");

    let sync_rt = SyncRuntime::from_runtime(runtime).expect("SyncRuntime::from_runtime");

    let bytes = Bytes::from(wat::parse_str(TARGET_WAT).expect("wat parse"));
    let compiled = sync_rt
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("sync-dispatch-target".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile_component");

    let imports = HostImports::new().register_sync("example:target/host", DoublingHandler);
    let mut inst = sync_rt
        .instantiate(
            &compiled,
            ExecutionContext::new().with_host_imports(imports),
        )
        .expect("instantiate under sync_dispatch");

    // The reentrant-safe primitive: wasmtime sync `Func::call`. Fails
    // pre-fix because instantiate flips `async_required` on the
    // store; succeeds post-fix because the sync wire keeps
    // `async_required = false`.
    let out = inst
        .call_export_reentrant("outer", &[Value::U32(21)])
        .expect("call_export_reentrant should succeed under sync_dispatch");
    assert_eq!(out, vec![Value::U32(42)]);

    // A second dispatch on the same instance proves the primitive
    // stays viable across calls — nothing in the sync wire is a
    // one-shot resource that would fail the next time.
    let out = inst
        .call_export_reentrant("outer", &[Value::U32(100)])
        .expect("call_export_reentrant should succeed on second call");
    assert_eq!(out, vec![Value::U32(200)]);
}

/// Companion: `SyncInstance::call_export` (which internally routes to
/// `Instance::call_export`) also uses sync `Func::call` under
/// `sync_dispatch = true` — the two dispatch surfaces stay compatible
/// on the same store. Without this, a `call_export` before a
/// `call_export_reentrant` would flip `async_required` and break the
/// re-entry primitive.
#[test]
fn from_engine_sync_dispatch_call_export_and_reentrant_share_store() {
    let engine = build_ducklink_style_engine();

    let runtime = WasmtimeV48Runtime::from_engine(
        engine,
        RuntimeConfig::default()
            .with_consume_fuel(false)
            .with_sync_dispatch(true),
    )
    .expect("WasmtimeV48Runtime::from_engine");
    let sync_rt = SyncRuntime::from_runtime(runtime).expect("SyncRuntime::from_runtime");

    let bytes = Bytes::from(wat::parse_str(TARGET_WAT).expect("wat parse"));
    let compiled = sync_rt
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("sync-dispatch-target-2".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile_component");

    let imports = HostImports::new().register_sync("example:target/host", DoublingHandler);
    let mut inst = sync_rt
        .instantiate(
            &compiled,
            ExecutionContext::new().with_host_imports(imports),
        )
        .expect("instantiate");

    // First call via `call_export` (which under sync_dispatch uses
    // sync `Func::call` internally — see the sync-dispatch branch on
    // `WasmtimeInstance::call_export`). Must not taint the store.
    let out = inst
        .call_export("outer", &[Value::U32(3)])
        .expect("call_export under sync_dispatch");
    assert_eq!(out, vec![Value::U32(6)]);

    // Now call_export_reentrant — must still succeed on the same
    // store because the sync wire keeps `async_required = false`.
    let out = inst
        .call_export_reentrant("outer", &[Value::U32(7)])
        .expect("call_export_reentrant after call_export");
    assert_eq!(out, vec![Value::U32(14)]);
}

/// Handler that reads through a shared mutable slot — proves the
/// sync-dispatch host wire threads state correctly the same way the
/// async wire does, and that the handler is invoked once per
/// `call_export_reentrant` call. Anchors the regression at the "sync
/// mode preserves the async mode's semantics" contract.
struct AccumulatingHandler {
    seen: std::sync::Arc<Mutex<Vec<u32>>>,
}

impl SyncHostCall for AccumulatingHandler {
    fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let v = match args.as_slice() {
            [Value::U32(n)] => *n,
            other => panic!("expected [U32(_)], got {other:?}"),
        };
        self.seen.lock().unwrap().push(v);
        Ok(vec![Value::U32(v + 1)])
    }
}

#[test]
fn from_engine_sync_dispatch_host_handler_sees_each_call() {
    let engine = build_ducklink_style_engine();
    let runtime = WasmtimeV48Runtime::from_engine(
        engine,
        RuntimeConfig::default()
            .with_consume_fuel(false)
            .with_sync_dispatch(true),
    )
    .expect("WasmtimeV48Runtime::from_engine");
    let sync_rt = SyncRuntime::from_runtime(runtime).expect("SyncRuntime::from_runtime");

    let bytes = Bytes::from(wat::parse_str(TARGET_WAT).expect("wat parse"));
    let compiled = sync_rt
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("sync-dispatch-accum".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile_component");

    // Share the observation vec into the handler and keep an outer
    // clone for post-call inspection. `register_sync` consumes the
    // handler by value; the Arc<Mutex<_>> is the shared window.
    let seen = std::sync::Arc::new(Mutex::new(Vec::<u32>::new()));
    let imports = HostImports::new().register_sync(
        "example:target/host",
        AccumulatingHandler { seen: seen.clone() },
    );
    let mut inst = sync_rt
        .instantiate(
            &compiled,
            ExecutionContext::new().with_host_imports(imports),
        )
        .expect("instantiate");

    for v in [10u32, 20, 30] {
        let out = inst
            .call_export_reentrant("outer", &[Value::U32(v)])
            .expect("call_export_reentrant");
        assert_eq!(out, vec![Value::U32(v + 1)]);
    }
    assert_eq!(seen.lock().unwrap().as_slice(), &[10, 20, 30]);
}

/// Foundational-correctness follow-up (2026-09-22) — under
/// `sync_dispatch = true`, `SyncInstance::call_wasi_http_incoming_handler`
/// on a component that is NOT a `wasi:http/proxy` guest surfaces the
/// same `MissingImport("wasi:http/incoming-handler@0.2.0", "handle")`
/// signal it gives in async mode. Prior to the sync-http wiring this
/// path returned a "sync_dispatch + http not yet supported" catch-all
/// when the sync proxy binding was populated, and a MissingImport
/// only when it wasn't — this test locks the always-MissingImport
/// contract now that the sync `call_handle` path is real.
///
/// This also anchors the mode-branch itself: `SyncRuntime`'s http
/// facade routes through `sync_dispatch_now_or_never` under
/// sync_dispatch (see `sync_runtime.rs`); before that change, the
/// facade always went through `tokio.block_on`, and this test would
/// still pass but under the wrong plumbing.
#[test]
fn from_engine_sync_dispatch_call_wasi_http_on_non_proxy_returns_missing_import() {
    let engine = build_ducklink_style_engine();
    let runtime = WasmtimeV48Runtime::from_engine(
        engine,
        RuntimeConfig::default()
            .with_consume_fuel(false)
            .with_sync_dispatch(true),
    )
    .expect("WasmtimeV48Runtime::from_engine");
    let sync_rt = SyncRuntime::from_runtime(runtime).expect("SyncRuntime::from_runtime");

    let bytes = Bytes::from(wat::parse_str(TARGET_WAT).expect("wat parse"));
    let compiled = sync_rt
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("sync-dispatch-non-proxy".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile_component");

    let imports = HostImports::new().register_sync("example:target/host", DoublingHandler);
    let mut inst = sync_rt
        .instantiate(
            &compiled,
            ExecutionContext::new().with_host_imports(imports),
        )
        .expect("instantiate");

    // TARGET_WAT does NOT export wasi:http/incoming-handler.handle, so
    // proxy_sync is None on the WasmtimeInstance. The sync http
    // dispatch must return the MissingImport shape identical to the
    // async path — no adapter-specific catch-all error.
    let err = inst
        .call_wasi_http_incoming_handler(HttpRequest::get("http://localhost/x"))
        .expect_err("expected MissingImport for non-proxy guest under sync_dispatch");
    match err {
        RuntimeError::MissingImport(_) => {}
        other => panic!(
            "expected MissingImport for wasi:http/incoming-handler on a non-proxy \
             component under sync_dispatch, got: {other:?}"
        ),
    }
}

/// P2 Slice 2 (2026-10-01) regression test — auto-derive the sync wire
/// from a `register_sync`-only `HostImports`, WITHOUT the consumer
/// naming `with_sync_dispatch(true)` on the config.
///
/// Pre-Slice-2 shape: this test would fail at
/// `call_export_reentrant` with "store configuration requires that
/// `*_async` functions are used instead" because the config field
/// defaults to false → wasmos uses the async wire → sync Func::call
/// is refused.
///
/// Post-Slice-2 shape: adapter observes `host_imports.all_sync() &&
/// !host_imports.is_empty()` and picks the sync linker helper, so
/// the test passes.
///
/// This locks the Slice 2 success criterion from
/// `docs/design/wasmos-api-redesign/p2-sync-async-close-plan.md` §3
/// Slice 2.
#[test]
fn host_imports_all_sync_auto_derives_sync_wire() {
    let engine = build_ducklink_style_engine();

    let runtime = WasmtimeV48Runtime::from_engine(
        engine,
        RuntimeConfig::default()
            // No .with_sync_dispatch(true) — the auto-derive must
            // pick the sync wire from the host imports' body shape.
            .with_consume_fuel(false),
    )
    .expect("WasmtimeV48Runtime::from_engine");

    let sync_rt = SyncRuntime::from_runtime(runtime).expect("SyncRuntime::from_runtime");

    let bytes = Bytes::from(wat::parse_str(TARGET_WAT).expect("wat parse"));
    let compiled = sync_rt
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("auto-derive-sync-wire".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile_component");

    // The only host import is register_sync-bodied. Slice 2 derives
    // sync_wire = (all_sync && !is_empty).
    let imports = HostImports::new().register_sync("example:target/host", DoublingHandler);
    let mut inst = sync_rt
        .instantiate(
            &compiled,
            ExecutionContext::new().with_host_imports(imports),
        )
        .expect("instantiate under auto-derived sync wire");

    // Falsification condition: if auto-derive didn't fire, the
    // sync Func::call path refuses with "store configuration
    // requires that `*_async` functions are used instead". The
    // test MUST reach the Value::U32(42) assertion for Slice 2
    // to be considered green.
    let out = inst
        .call_export_reentrant("outer", &[Value::U32(21)])
        .expect(
            "call_export_reentrant should succeed on an auto-derived sync wire \
             (Slice 2 falsification condition)",
        );
    assert_eq!(out, vec![Value::U32(42)]);
}
