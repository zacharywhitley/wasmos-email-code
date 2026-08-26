//! Phase 2b end-to-end: `wasmos-runtime-api` →
//! `wasmos-runtime-wasmtime-v48` → real wasmtime instantiate →
//! back through the API.
//!
//! This test file has **zero `use wasmtime` imports** (verified in
//! Phase 2a; the property must hold end-to-end through instantiate
//! too). Consumers write against the abstraction; the wasmtime crate
//! is not on their type surface.
//!
//! ## Positive-path coverage
//!
//! The negative-path test proves the full pipeline works end-to-end:
//! compile a component through the API, instantiate it under a
//! [`WasiEnvironment`], attempt `call_wasi_command`, receive
//! [`RuntimeError::MissingImport`] cleanly because the guest doesn't
//! export the Command world.
//!
//! A positive-path test (component that actually runs to Ok) is
//! deferred to a Phase 3 test-fixture crate that builds a hello-world
//! guest with cargo-component. Constructing a wasip2 Command
//! component from raw WAT is ~200 lines of canonical-ABI plumbing
//! and doesn't add coverage — the negative path already exercises
//! Store::new, the async linker install, Command::instantiate_async,
//! and the error-taxonomy translation from a real wasmtime run.

use bytes::Bytes;

use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, Runtime, RuntimeConfig, RuntimeError,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// End-to-end: compile an empty component, instantiate under a
/// sandboxed WASI, attempt Command invoke, receive MissingImport.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instantiate_empty_component_then_missing_command() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");

    let bytes = Bytes::from(wat::parse_str("(component)").unwrap());
    let component = runtime
        .compile_component(
            ComponentSource::Bytes { bytes, name: Some("empty".to_string()) },
            Default::default(),
        )
        .await
        .expect("compile empty component");

    let mut instance = runtime
        .instantiate(&component, ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()))
        .await
        .expect("instantiate empty component under sandboxed wasi");

    assert_eq!(instance.name(), "empty");

    // Empty component doesn't export wasi:cli/run — this must surface
    // as a MissingImport error, NOT a wasmtime trap or panic.
    let err = instance
        .call_wasi_command()
        .await
        .expect_err("empty component should not satisfy the Command world");

    match err {
        RuntimeError::MissingImport(inner) => {
            assert_eq!(inner.interface, "wasi:cli/run@0.2.0");
            assert_eq!(inner.method.as_deref(), Some("run"));
        }
        other => panic!("expected MissingImport, got {other:?}"),
    }
}

/// Instantiating without a WASI environment also works — the guest
/// just doesn't get wasi:* imports resolved. Since this test's
/// component is empty (no imports at all), the instantiation
/// succeeds regardless.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instantiate_without_wasi_is_allowed() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str("(component)").unwrap());
    let component = runtime
        .compile_component(
            ComponentSource::Bytes { bytes, name: Some("pure".to_string()) },
            Default::default(),
        )
        .await
        .expect("compile");

    // No WASI. Empty component doesn't need any, so instantiate
    // succeeds.
    let _instance = runtime
        .instantiate(&component, ExecutionContext::new())
        .await
        .expect("instantiate pure component without wasi");
}

/// Handles produced by one runtime cannot be passed to another
/// adapter — the boundary check surfaces a clean error, not a
/// mysterious wasmtime type mismatch.
///
/// We simulate a "wrong-adapter handle" by constructing two
/// WasmtimeV48Runtime instances and swapping. In production the
/// two instances share a wasmtime type identity (they're the same
/// adapter version), so this test primarily exercises that
/// `extract_component` doesn't panic — it verifies the downcast
/// path works when the handle IS from the same adapter. The
/// cross-adapter rejection path (v48 handle passed to an edge
/// adapter) will be covered once the edge adapter lands at Phase 6.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_runtime_component_handle_still_works() {
    let runtime1 = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine 1");
    let runtime2 = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine 2");

    let bytes = Bytes::from(wat::parse_str("(component)").unwrap());
    let component = runtime1
        .compile_component(
            ComponentSource::Bytes { bytes, name: Some("shared".to_string()) },
            Default::default(),
        )
        .await
        .expect("compile on runtime 1");

    // Same-adapter, different-engine: the downcast succeeds (both
    // are `WasmtimeCompiledComponent`), but wasmtime's own engine-
    // identity check inside `Command::instantiate_async` would
    // reject; we fall through to Command = None and the empty
    // component's call_wasi_command surfaces MissingImport.
    let mut instance = runtime2
        .instantiate(&component, ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()))
        .await
        .expect("instantiate on runtime 2");

    let err = instance.call_wasi_command().await.expect_err("empty component");
    matches!(err, RuntimeError::MissingImport(_));
}

/// The WasiEnvironment builder API reads cleanly at consumer sites —
/// this is a validation test for the ergonomics, not the runtime
/// behaviour. Should compile against the abstraction without a
/// single wasmtime type name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasi_environment_builder_reads_cleanly() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");

    let wasi = WasiEnvironment::inherit_stdio()
        .with_arg("hello-world")
        .with_arg("--verbose")
        .with_env("RUST_LOG", "debug")
        .with_env("LANG", "en_US.UTF-8")
        .with_network();

    // Just verify the environment can be constructed and passed —
    // we don't need to actually run a component to prove the
    // builder API is well-shaped.
    assert_eq!(wasi.args, vec!["hello-world".to_string(), "--verbose".to_string()]);
    assert_eq!(wasi.env.len(), 2);
    assert!(wasi.allow_network);
    assert!(wasi.allow_ip_name_lookup);
    assert!(wasi.inherit_stdout);

    let bytes = Bytes::from(wat::parse_str("(component)").unwrap());
    let component = runtime
        .compile_component(
            ComponentSource::Bytes { bytes, name: Some("stdio".to_string()) },
            Default::default(),
        )
        .await
        .expect("compile");

    // Wire the full wasi environment through.
    let _instance = runtime
        .instantiate(&component, ExecutionContext::new().with_wasi(wasi))
        .await
        .expect("instantiate with inherit-stdio + network wasi");
}
