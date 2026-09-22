//! ADR-0029 Phase 6.24 — cross-instance sync reentry end-to-end.
//!
//! Two `SyncInstance`s: a SOURCE that exports `double(u32) -> u32`
//! and a TARGET that imports a `reenter(u32) -> u32` host and
//! exports `outer(u32) -> u32` which calls that host. The target's
//! sync host handler holds a `SyncCrossInstanceHandle` (snapshotted
//! from source) and dispatches through it back into source. A
//! successful `target.call_export("outer", [21]) == [42]` proves the
//! cross-instance sync reentry primitive works end-to-end.
//!
//! See `docs/design/runtime-abstraction/phase-6-24-cross-instance-sync-reentry.md`.

#![cfg(feature = "sync-facade")]
#![allow(unsafe_code)]

use std::sync::Mutex;

use bytes::Bytes;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, ExecutionContext, HostCallContext, HostImports,
    RuntimeConfig, RuntimeResult, SyncHostCall, Value,
};
use wasmos_runtime_wasmtime_v48::{
    sync_export_bridge::ExportResourceTable, SyncCrossInstanceHandle, SyncInstance, SyncRuntime,
};

/// SOURCE component — a single exported `double(u32) -> u32`.
const SOURCE_WAT: &str = r#"
(component
  (core module $shim
    (func (export "double") (param i32) (result i32)
      local.get 0
      local.get 0
      i32.add))
  (core instance $inst (instantiate $shim))
  (func (export "double") (param "v" u32) (result u32)
    (canon lift (core func $inst "double"))))
"#;

/// TARGET component — imports `example:target/host.reenter` and
/// exports `outer(v) -> u32` that calls the host with `v`.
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

/// The target's sync host handler for `example:target/host.reenter`.
/// Owns a `SyncCrossInstanceHandle` to SOURCE (stashed at handler
/// construction) and dispatches `source.double(v)` through it.
///
/// The handle is held under a `Mutex` so `&self` on `call` can
/// take a mutable borrow — the primitive's `call_export_sync`
/// takes `&mut self` on the handle (it fabricates a `&mut Store`
/// for one call and drops it before returning).
struct ReenteringHandler {
    handle: Mutex<SyncCrossInstanceHandle>,
}

impl SyncHostCall for ReenteringHandler {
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
        let mut handle_guard = self.handle.lock().unwrap();
        let mut resources = ExportResourceTable::new();
        // SAFETY: the SOURCE instance is quiescent at this point —
        // the outer `target.call_export("outer", …)` is what fired
        // this handler, and SOURCE is a DIFFERENT SyncInstance not
        // driving any call. Same OS thread (the target's tokio
        // executor thread — cross-runtime block_on isn't in play
        // because the sync bridge dispatches wasmtime's sync
        // Func::call, no tokio involvement). SOURCE built with
        // allow_host_callback_reentry = true. No aliasing borrows.
        unsafe {
            handle_guard.call_export_sync(
                None,
                "double",
                &[Value::U32(v)],
                &mut resources,
            )
        }
    }
}

fn build_source(sync_rt: &SyncRuntime) -> wasmos_runtime_wasmtime_v48::SyncInstance {
    let bytes = Bytes::from(wat::parse_str(SOURCE_WAT).expect("SOURCE wat parse"));
    let compiled = sync_rt
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("cross-instance-source".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile SOURCE");
    sync_rt
        .instantiate(&compiled, ExecutionContext::new())
        .expect("instantiate SOURCE")
}

fn build_target(
    sync_rt: &SyncRuntime,
    handler: ReenteringHandler,
) -> wasmos_runtime_wasmtime_v48::SyncInstance {
    let bytes = Bytes::from(wat::parse_str(TARGET_WAT).expect("TARGET wat parse"));
    let compiled = sync_rt
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("cross-instance-target".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile TARGET");
    let imports = HostImports::new().register_sync("example:target/host", handler);
    sync_rt
        .instantiate(&compiled, ExecutionContext::new().with_host_imports(imports))
        .expect("instantiate TARGET")
}

#[test]
fn cross_instance_sync_reentry_round_trip() {
    let mut config = RuntimeConfig::default();
    config.allow_host_callback_reentry = true;

    // Both SyncInstances share the same SyncRuntime to keep the test
    // compact. Sharing the runtime is not required by the primitive
    // — each SyncInstance could live under its own SyncRuntime and
    // the cross-instance handle would still work.
    let sync_rt = SyncRuntime::new(config).expect("SyncRuntime::new");

    let mut source = build_source(&sync_rt);
    // SAFETY: source is quiescent (no call in progress), the handle
    // will be used from the target's sync host handler on the same
    // OS thread (tokio spawns the block_on task on the runtime's
    // executor). See `SyncCrossInstanceHandle::call_export_sync`
    // safety block.
    let handle = unsafe { source.cross_instance_reentry_handle() };

    let handler = ReenteringHandler {
        handle: Mutex::new(handle),
    };
    let mut target = build_target(&sync_rt, handler);

    // Drive target.outer(21) → host.reenter(21) → source.double(21) → 42
    let out = target
        .call_export("outer", &[Value::U32(21)])
        .expect("target outer call");
    assert_eq!(out, vec![Value::U32(42)]);

    // Second call proves the primitive is re-invokable — the raw
    // pointer survives the previous dispatch cleanly.
    let out = target
        .call_export("outer", &[Value::U32(100)])
        .expect("target outer call #2");
    assert_eq!(out, vec![Value::U32(200)]);

    // Explicitly keep `source` alive through both calls so the raw
    // pointer inside the handler's handle is valid. Drop-order is
    // enforced by lexical scope here.
    drop(source);
}

/// Cross-instance sync reentry with SOURCE and TARGET on
/// SEPARATE `SyncRuntime`s (each with its own private tokio
/// runtime). This is the shape ducklink's core + extension will
/// use — the core component is instantiated by one SyncRuntime,
/// the extension by another, and the primitive dispatches across
/// the boundary.
///
/// Locks that the primitive doesn't depend on shared tokio state
/// between source and target: source's store pointer is
/// dereferenced from target's callback thread, and the sync
/// export bridge drives the underlying wasmtime `Func::call`
/// synchronously without touching either tokio runtime.
#[test]
fn cross_instance_sync_reentry_across_separate_runtimes() {
    let mut config = RuntimeConfig::default();
    config.allow_host_callback_reentry = true;

    // Two separate SyncRuntimes, each with its own private tokio
    // runtime. Matches ducklink's core-vs-extension split.
    let source_rt = SyncRuntime::new(RuntimeConfig::default())
        .expect("source SyncRuntime::new");
    let target_rt = SyncRuntime::new(config)
        .expect("target SyncRuntime::new");

    let mut source = build_source(&source_rt);
    // SAFETY: source is quiescent; source_rt outlives the handle
    // by lexical scope (the handler holds it via the target's
    // registered SyncHostCall, which is dropped when target is
    // dropped — before source_rt goes).
    let handle = unsafe { source.cross_instance_reentry_handle() };

    let handler = ReenteringHandler {
        handle: Mutex::new(handle),
    };
    let mut target = build_target(&target_rt, handler);

    let out = target
        .call_export("outer", &[Value::U32(50)])
        .expect("cross-runtime outer call");
    assert_eq!(out, vec![Value::U32(100)]);

    // Second call locks that the source's tokio runtime doesn't
    // enter a weird state after the first sync bridge dispatch.
    let out = target
        .call_export("outer", &[Value::U32(7)])
        .expect("cross-runtime outer call #2");
    assert_eq!(out, vec![Value::U32(14)]);

    // Explicit drop-order: target first (drops the handler with
    // its handle), then source (whose raw pointer is now
    // unreferenced), then the runtimes.
    drop(target);
    drop(source);
    drop(source_rt);
    drop(target_rt);
}

/// The wasmos-native dispatch variant (`call_export_via_store`)
/// works end-to-end without an `ExportResourceTable`. For a
/// resource-free export this is behaviourally identical to
/// `call_export_sync`, but proves the invoke_func_sync path
/// (using the store's AdapterHostState) resolves + dispatches
/// correctly. Consumers holding Value::Resource for real
/// resources use this variant to avoid wasmtime types at the API
/// boundary — behaviour for that path is tested by ducklink's
/// end-to-end suite where a resource-carrying fixture already
/// exists.
struct ReenteringHandlerViaStore {
    handle: Mutex<SyncCrossInstanceHandle>,
}

impl SyncHostCall for ReenteringHandlerViaStore {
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
        let mut handle_guard = self.handle.lock().unwrap();
        // SAFETY: same invariants as the round-trip test.
        unsafe {
            // "double" is a root-level export (not inside an
            // interface), so bare name — no "iface#method" form.
            handle_guard.call_export_via_store("double", &[Value::U32(v)])
        }
    }
}

fn build_target_via_store(
    sync_rt: &SyncRuntime,
    handler: ReenteringHandlerViaStore,
) -> SyncInstance {
    let bytes = Bytes::from(wat::parse_str(TARGET_WAT).expect("TARGET wat parse"));
    let compiled = sync_rt
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("cross-instance-target-via-store".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile TARGET");
    let imports = HostImports::new().register_sync("example:target/host", handler);
    sync_rt
        .instantiate(&compiled, ExecutionContext::new().with_host_imports(imports))
        .expect("instantiate TARGET")
}

#[test]
fn cross_instance_sync_reentry_via_store_round_trip() {
    let sync_rt = SyncRuntime::new(RuntimeConfig::default())
        .expect("SyncRuntime::new");

    let mut source = build_source(&sync_rt);
    // SAFETY: same invariants as the primary round-trip test.
    let handle = unsafe { source.cross_instance_reentry_handle() };

    let handler = ReenteringHandlerViaStore {
        handle: Mutex::new(handle),
    };
    let mut target = build_target_via_store(&sync_rt, handler);

    let out = target
        .call_export("outer", &[Value::U32(21)])
        .expect("via-store outer call");
    assert_eq!(out, vec![Value::U32(42)]);

    drop(source);
}

/// Cross-instance sync reentry works under the DEFAULT
/// `RuntimeConfig` too (`allow_host_callback_reentry = false`),
/// unlike Phase 6.22's same-instance reentry which requires the
/// config knob. Because the two `SyncInstance`s are independent
/// wasmtime component instances, wasmtime's `may_enter` gate on
/// the SOURCE has no "already-entered" state to reject the nested
/// entry — the TARGET is what's entered, not the SOURCE.
///
/// This is a genuinely stronger guarantee than the same-instance
/// primitive: cross-instance sync reentry doesn't require trading
/// away `wasm_component_model_async` / concurrency support.
///
/// The test asserts the same round-trip result the primary
/// test gets under the config-knob-on path, proving parity.
#[test]
fn cross_instance_sync_reentry_works_under_default_config() {
    // Default config: async component model ON, concurrency ON.
    let sync_rt =
        SyncRuntime::new(RuntimeConfig::default()).expect("SyncRuntime::new default");

    let mut source = build_source(&sync_rt);
    // SAFETY: same invariants as the round-trip test.
    let handle = unsafe { source.cross_instance_reentry_handle() };

    let handler = ReenteringHandler {
        handle: Mutex::new(handle),
    };
    let mut target = build_target(&sync_rt, handler);

    let out = target
        .call_export("outer", &[Value::U32(21)])
        .expect("cross-instance reentry succeeds under default config");
    assert_eq!(out, vec![Value::U32(42)]);

    drop(source);
}

