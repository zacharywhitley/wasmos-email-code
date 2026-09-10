//! Phase 2b end-to-end: `wasmos-runtime-api` →
//! `wasmos-runtime-wasmtime-edge` → real wasmtime instantiate →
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
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, RuntimeConfig, RuntimeError};
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;

/// End-to-end: compile an empty component, instantiate under a
/// sandboxed WASI, attempt Command invoke, receive MissingImport.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instantiate_empty_component_then_missing_command() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("engine");

    let bytes = Bytes::from(wat::parse_str("(component)").unwrap());
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("empty".to_string()),
            },
            Default::default(),
        )
        .await
        .expect("compile empty component");

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()),
        )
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
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str("(component)").unwrap());
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("pure".to_string()),
            },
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

/// A compiled component cannot be instantiated on a runtime whose
/// engine did not produce it. The two-phase instantiate that landed
/// in Phase 4-preflight (raw instantiate + optional Command binding)
/// surfaces this cleanly as `Instantiation` — the wasmtime engine's
/// own identity check bubbles through the error-translation seam
/// rather than being swallowed.
///
/// The rejection is a wasmtime-level engine-identity mismatch, not
/// an adapter-level one — the `as_any` downcast still succeeds
/// because both handles were produced by the same adapter version.
/// The engine-identity check is what wasmtime enforces at
/// `Linker::instantiate_async` (see the "cross-`Engine`
/// instantiation" error text).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_engine_component_handle_rejected() {
    let runtime1 = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("engine 1");
    let runtime2 = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("engine 2");

    let bytes = Bytes::from(wat::parse_str("(component)").unwrap());
    let component = runtime1
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("shared".to_string()),
            },
            Default::default(),
        )
        .await
        .expect("compile on runtime 1");

    let err = runtime2
        .instantiate(
            &component,
            ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()),
        )
        .await
        .expect_err("cross-engine instantiate should fail");

    match err {
        RuntimeError::Instantiation(inner) => {
            assert!(
                inner.message.contains("cross-`Engine`") || inner.message.contains("Engine"),
                "instantiation error should name the engine mismatch; got: {}",
                inner.message
            );
        }
        other => panic!("expected Instantiation, got {other:?}"),
    }
}

/// The WasiEnvironment builder API reads cleanly at consumer sites —
/// this is a validation test for the ergonomics, not the runtime
/// behaviour. Should compile against the abstraction without a
/// single wasmtime type name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasi_environment_builder_reads_cleanly() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("engine");

    let wasi = WasiEnvironment::inherit_stdio()
        .with_arg("hello-world")
        .with_arg("--verbose")
        .with_env("RUST_LOG", "debug")
        .with_env("LANG", "en_US.UTF-8")
        .with_network();

    // Just verify the environment can be constructed and passed —
    // we don't need to actually run a component to prove the
    // builder API is well-shaped.
    assert_eq!(
        wasi.args,
        vec!["hello-world".to_string(), "--verbose".to_string()]
    );
    assert_eq!(wasi.env.len(), 2);
    assert!(wasi.allow_network);
    assert!(wasi.allow_ip_name_lookup);
    assert!(wasi.inherit_stdout);

    let bytes = Bytes::from(wat::parse_str("(component)").unwrap());
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("stdio".to_string()),
            },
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
