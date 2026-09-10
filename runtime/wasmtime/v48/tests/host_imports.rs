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
