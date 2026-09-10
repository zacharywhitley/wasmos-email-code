//! Smoke tests proving the selector faithfully forwards to the
//! backing adapter and passes the conformance suite through the
//! selector-level type alias.
//!
//! Zero adapter-specific names in this test file — every reference is
//! via the `wasmos_runtime_select` re-exports. This is what
//! consumers should look like.

use bytes::Bytes;

use wasmos_runtime_select::{
    ComponentSource, ExecutionContext, Runtime, RuntimeConfig, SELECTED_ADAPTER_LABEL,
    SelectedRuntime, Value, WasiEnvironment,
};

/// The selected runtime satisfies the same contract the adapter did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_runtime_satisfies_runtime_trait() {
    let runtime = SelectedRuntime::new(RuntimeConfig::default()).expect("construct selected");
    let meta = runtime.metadata();
    assert!(!meta.implementation.is_empty());
    assert!(!meta.adapter.is_empty());
    // The label constant matches the feature flag; today only
    // wasmtime-lts is possible.
    assert_eq!(SELECTED_ADAPTER_LABEL, "wasmtime-lts");
}

/// Compile-instantiate-invoke works exactly as it does through the
/// adapter — the selector is a zero-overhead facade.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_runtime_compiles_and_invokes() {
    let runtime = SelectedRuntime::new(RuntimeConfig::default()).expect("construct");

    let bytes = Bytes::from(
        wat::parse_str(
            r#"
                (component
                  (core module $m
                    (func (export "id") (param i32) (result i32) local.get 0))
                  (core instance $i (instantiate $m))
                  (func (export "id") (param "v" u32) (result u32)
                    (canon lift (core func $i "id"))))
            "#,
        )
        .expect("wat"),
    );
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("id".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile");

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()),
        )
        .await
        .expect("instantiate");

    let out = instance
        .call_export("id", &[Value::U32(0xDEADBEEF)])
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(0xDEADBEEF)]);
}

/// The selector passes the runtime-independent conformance suite —
/// same 23 checks the adapter passed, verified against the selected
/// type alias instead of a specific adapter type. This is the
/// executable proof that the selector doesn't smuggle behaviour
/// changes past the abstraction boundary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_runtime_passes_conformance() {
    let runtime = SelectedRuntime::new(RuntimeConfig::default()).expect("construct");
    let report = wasmos_runtime_conformance::run_conformance(&runtime).await;
    assert!(
        report.all_passed(),
        "conformance failures via selector:\n{report}"
    );
}
