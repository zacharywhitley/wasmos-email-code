//! Phase 4 unblocker: `ExecutionContext::with_host_imports` +
//! [`wasmos_runtime_api::HostCall`] end-to-end.
//!
//! Constructs a component that imports a WIT interface, registers a
//! [`HostCall`] handler, and verifies the handler receives the
//! guest's call.
//!
//! The test uses a hand-written WAT component with an interface
//! import — the same pattern Phase 4 migrations of the adapter-*
//! crates will use. Zero `use wasmtime` in the test file.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;
use bytes::Bytes;

use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, HostCall, HostImports, Runtime, RuntimeConfig,
    RuntimeResult, Value,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// A WAT component that imports `example:host/echo` (a single
/// method `bump(v: u32) -> u32`) and exports a `run(v: u32) -> u32`
/// that calls the imported method and returns the result.
const CALLER_COMPONENT_WAT: &str = r#"
(component
  (import "example:host/echo"
    (instance $host
      (export "bump" (func (param "v" u32) (result u32)))))

  (core module $shim
    (import "" "bump" (func $bump (param i32) (result i32)))
    (func (export "run") (param i32) (result i32)
      local.get 0
      call $bump))

  (core func $bump (canon lower (func $host "bump")))
  (core instance $inst (instantiate $shim
    (with "" (instance
      (export "bump" (func $bump))))))

  (func (export "run") (param "v" u32) (result u32)
    (canon lift (core func $inst "run"))))
"#;

/// A HostCall that records how many times it was invoked and echoes
/// each u32 arg back after adding 100 — so a test can verify the
/// guest received the expected transformed value.
struct BumpHandler {
    calls: Arc<AtomicU32>,
}

#[async_trait]
impl HostCall for BumpHandler {
    async fn call(
        &self,
        _ctx: &mut wasmos_runtime_api::HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(method, "bump");
        let arg = match args.as_slice() {
            [Value::U32(n)] => *n,
            other => panic!("bump expected [U32(_)], got {other:?}"),
        };
        Ok(vec![Value::U32(arg + 100)])
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_import_handler_receives_guest_call() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str(CALLER_COMPONENT_WAT).expect("wat parse"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("caller".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile");

    let calls = Arc::new(AtomicU32::new(0));
    let imports = HostImports::new().register(
        "example:host/echo",
        Arc::new(BumpHandler {
            calls: Arc::clone(&calls),
        }),
    );

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(WasiEnvironment::sandboxed())
                .with_host_imports(imports),
        )
        .await
        .expect("instantiate");

    // Guest's `run(v)` calls host `bump(v)` which returns v + 100.
    let results = instance
        .call_export("run", &[Value::U32(41)])
        .await
        .expect("call");
    assert_eq!(results, vec![Value::U32(141)]);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "host handler should have been called once"
    );

    // Second call — same handler, incrementing counter.
    let results = instance
        .call_export("run", &[Value::U32(0)])
        .await
        .expect("call");
    assert_eq!(results, vec![Value::U32(100)]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_host_import_registration_traps_at_call_time() {
    // Since Phase 6.2.d.1 (the wasmos-native e2e conformance check
    // needed permissive-instantiate to coexist with the fixture's
    // new provider import surface), the adapter installs undefined
    // imports as runtime-trap stubs via
    // `linker.define_unknown_imports_as_traps`. Instantiate now
    // SUCCEEDS with any component; the missing-import trap fires
    // only when the guest actually calls the unbound import — which
    // is what this test's name has claimed all along.
    //
    // Trap-stubbing is gated on `context.wasi.is_none()` in
    // `runtime/wasmtime/v48/src/runtime.rs` — installing it AFTER
    // `add_to_linker_async` would recurse into wasi:io/streams etc.
    // and silently shadow the real wasi-p2 wiring with `()`-typed
    // resources. This test therefore does NOT declare a WASI
    // environment; the CALLER_COMPONENT_WAT fixture doesn't use
    // WASI imports, so a no-WASI context is the natural way to
    // exercise the trap-stub path.
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str(CALLER_COMPONENT_WAT).expect("wat parse"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("no-handler".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile");

    // Instantiate succeeds without the example:host/echo import
    // registered (adapter installs a trap-stub in its place).
    let mut instance = runtime
        .instantiate(&component, ExecutionContext::new())
        .await
        .expect("instantiate should succeed under the permissive-import policy");

    // Guest's `run(v)` calls the (unbound) host `bump(v)`; wasmtime's
    // auto-installed trap-stub fires and returns an error.
    let err = instance
        .call_export("run", &[Value::U32(42)])
        .await
        .expect_err("guest run() should trap on the unbound import");
    let msg = err.to_string();
    // Trap fired — wasmtime surfaces this as "error while executing
    // at wasm backtrace" (the trap-stub raises via the import call).
    assert!(
        msg.contains("wasm backtrace") || msg.contains("unknown import") || msg.contains("trap"),
        "expected a wasm-trap error on the unbound import call; got {msg}"
    );
}

/// Baseline: registering a handler for an interface the guest does
/// NOT import is silently ignored by default. This keeps the "one
/// shared HostImports set reused across many components" pattern
/// working — a consumer registering a superset of interfaces isn't
/// forced to trim per component.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unused_host_registration_is_silently_ignored_by_default() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str(CALLER_COMPONENT_WAT).expect("wat parse"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("permissive".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile");

    // The guest imports ONLY `example:host/echo`; register a
    // second interface it doesn't import.
    let calls = Arc::new(AtomicU32::new(0));
    let imports = HostImports::new()
        .register(
            "example:host/echo",
            Arc::new(BumpHandler {
                calls: Arc::clone(&calls),
            }),
        )
        .register(
            "example:host/never-imported",
            Arc::new(BumpHandler {
                calls: Arc::clone(&calls),
            }),
        );

    // Instantiate MUST succeed — the extra registration is inert.
    runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(WasiEnvironment::sandboxed())
                .with_host_imports(imports),
        )
        .await
        .expect("permissive mode: extra registration must not block instantiate");
}

/// Opt-in strict mode: the SAME setup must now fail at
/// instantiate-time with a `MissingImport` naming the unused
/// interface. Motivating use case: an audit or conformance gate
/// that wants to prove every registered handler is actually
/// reachable by the guest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strict_host_registration_rejects_unused_interface() {
    use wasmos_runtime_api::error::RuntimeError;

    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str(CALLER_COMPONENT_WAT).expect("wat parse"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("strict".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile");

    let calls = Arc::new(AtomicU32::new(0));
    let imports = HostImports::new()
        .register(
            "example:host/echo",
            Arc::new(BumpHandler {
                calls: Arc::clone(&calls),
            }),
        )
        .register(
            "example:host/never-imported",
            Arc::new(BumpHandler {
                calls: Arc::clone(&calls),
            }),
        );

    let err = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(WasiEnvironment::sandboxed())
                .with_host_imports(imports)
                .with_strict_host_registration(true),
        )
        .await
        .expect_err("strict mode: unused registration must be rejected");

    match err {
        RuntimeError::MissingImport(mi) => {
            let msg = mi.to_string();
            assert!(
                msg.contains("example:host/never-imported"),
                "expected unused iface in error, got {msg}"
            );
        }
        other => panic!("expected MissingImport, got {other:?}"),
    }
}

// ---------------------------------------------------------------
// Phase 6.22 — ReentryCapability integration
// ---------------------------------------------------------------

/// A component that exports `outer(v: u32) -> u32` and
/// `double(v: u32) -> u32`, plus imports a single host method
/// `trigger(v: u32) -> u32`. The guest's `outer` implementation
/// calls the host's `trigger`, and the host handler is expected to
/// re-enter the SAME instance to call `double` and return its
/// result — so `outer(N)` observes `N * 2` when reentry works.
///
/// This exercises the wasmos-native Phase 6.22 path end-to-end:
/// host handler → `ctx.reentry()` → `.call_export("double", …)` →
/// guest export → return unwound back through the host handler to
/// `outer`'s continuation.
const REENTRY_COMPONENT_WAT: &str = r#"
(component
  (import "example:host/reentry"
    (instance $host
      (export "trigger" (func (param "v" u32) (result u32)))))

  (core module $shim
    (import "" "trigger" (func $trigger (param i32) (result i32)))
    (func (export "outer") (param i32) (result i32)
      local.get 0
      call $trigger)
    (func (export "double") (param i32) (result i32)
      local.get 0
      local.get 0
      i32.add))

  (core func $trigger (canon lower (func $host "trigger")))
  (core instance $inst (instantiate $shim
    (with "" (instance
      (export "trigger" (func $trigger))))))

  (func (export "outer") (param "v" u32) (result u32)
    (canon lift (core func $inst "outer")))
  (func (export "double") (param "v" u32) (result u32)
    (canon lift (core func $inst "double"))))
"#;

/// A HostCall that uses the Phase 6.22 reentry surface to call the
/// guest's `double` export with the arg it received, returning
/// that as the trigger's result.
struct ReenteringHandler;

#[async_trait]
impl HostCall for ReenteringHandler {
    async fn call(
        &self,
        ctx: &mut wasmos_runtime_api::HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        assert_eq!(method, "trigger");
        let v = match args.as_slice() {
            [Value::U32(n)] => *n,
            other => panic!("trigger expected [U32(_)], got {other:?}"),
        };
        // Reentry: dispatch a nested call_export on the SAME
        // instance that dispatched this host handler. Under async
        // component-model config, the nested call traps with
        // `CannotEnterComponent`; we propagate the error so the
        // test can assert on the trap shape.
        let mut reentry = ctx.reentry()?;
        reentry.call_export("double", &[Value::U32(v)]).await
    }
}

/// Phase 6.22 constraint test — under wasmos's current wasmtime v48
/// config (`wasm_component_model_async(true)`, which forces
/// `concurrency_support(true)`), attempting to reenter the same
/// component instance from a host handler traps with
/// `CannotEnterComponent`. wasmtime's async component model tracks
/// which instance is entered on the current guest task and rejects
/// nested calls on it.
///
/// The Phase 6.22 API surface is wired end-to-end
/// (`HostCallContext::reentry()` returns a working
/// `ReentryCapability`; `WasmtimeReentryCapability::call_export`
/// resolves the export + invokes it), but the trap fires when
/// wasmtime's `may_enter` check on the ComponentInstance's stored
/// state sees the target instance is already entered.
///
/// This test locks that behaviour: the reentry surface DOES
/// resolve the export (proving the plumbing works) and DOES
/// dispatch the call (proving the reborrow is well-formed), but
/// the guest export's execution traps in wasmtime before returning
/// a value. When the follow-up config knob lands (trade
/// `wasm_component_model_async` for reentry), a second test will
/// assert the reentry succeeds under that config.
///
/// See phase-6-22-async-safe-reentry.md for the constraint
/// analysis.
/// Sibling of `host_handler_reentry_traps_under_async_component_model`
/// below — under the opt-in
/// `RuntimeConfig::allow_host_callback_reentry`, the adapter
/// configures wasmtime with `wasm_component_model_async(false)` +
/// `concurrency_support(false)`. In that mode `may_enter`
/// unconditionally permits reentry (the `concurrent_disabled`
/// shim), so the nested `call_export` on the same instance
/// actually runs.
///
/// This test locks that behaviour: `outer(21)` → host `trigger(21)`
/// → reentry → guest `double(21)` → 42.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_handler_reentry_succeeds_with_allow_config() {
    let mut config = RuntimeConfig::default();
    config.allow_host_callback_reentry = true;
    let runtime = WasmtimeV48Runtime::new(config).expect("engine");
    let bytes = Bytes::from(wat::parse_str(REENTRY_COMPONENT_WAT).expect("wat parse"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("reentry-allow".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile");

    let imports = HostImports::new().register("example:host/reentry", Arc::new(ReenteringHandler));

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(WasiEnvironment::sandboxed())
                .with_host_imports(imports),
        )
        .await
        .expect("instantiate");

    // outer(21) → trigger(21) → [host reenters] → double(21) → 42
    let results = instance
        .call_export("outer", &[Value::U32(21)])
        .await
        .expect("call succeeds under allow_host_callback_reentry");
    assert_eq!(results, vec![Value::U32(42)]);

    // Second call: outer(100) → 200 — reentry surface survives
    // across multiple outer calls on the same instance.
    let results = instance
        .call_export("outer", &[Value::U32(100)])
        .await
        .expect("call");
    assert_eq!(results, vec![Value::U32(200)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_handler_reentry_traps_under_async_component_model() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str(REENTRY_COMPONENT_WAT).expect("wat parse"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("reentry".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile");

    let imports = HostImports::new().register("example:host/reentry", Arc::new(ReenteringHandler));

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(WasiEnvironment::sandboxed())
                .with_host_imports(imports),
        )
        .await
        .expect("instantiate");

    // outer(21) → trigger(21) → [host tries to reenter] → traps
    // with "cannot enter component instance".
    let err = instance
        .call_export("outer", &[Value::U32(21)])
        .await
        .expect_err(
            "reentry under async component-model config should trap; \
             if this succeeds, the wasmtime constraint changed and the \
             capability should now be advertised",
        );
    let msg = format!("{err:?}");
    assert!(
        msg.contains("cannot enter component instance"),
        "expected CannotEnterComponent trap; got {msg}"
    );
}
