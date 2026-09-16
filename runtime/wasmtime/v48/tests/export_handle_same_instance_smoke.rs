//! Security-posture smoke: ExportHandle from Instance A must be
//! rejected when passed to Instance B's call_export_handle.
//!
//! Landed 2026-09-16 in the security-posture review pass.
//! Adapter enforces same-instance origin via an instance-id
//! stamp on WasmtimeExportHandle checked in call_export_handle.

use bytes::Bytes;

use wasmos_runtime_api::component::ComponentSource;
use wasmos_runtime_api::config::RuntimeConfig;
use wasmos_runtime_api::context::ExecutionContext;
use wasmos_runtime_api::{Runtime, Value};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

// Two components, each exporting a "get" function via the
// wasi:cli/run world. We use the wasip2 Command world stub because
// wasip1-compat instantiation is well-supported by the v48
// adapter's linker wiring.
const EXPORTER_COMPONENT: &str = r#"
    (component
        (core module $m
            (func (export "run") (result i32) i32.const 42))
        (core instance $ci (instantiate $m))
        (func (export "run") (result u32)
            (canon lift (core func $ci "run"))))
"#;

async fn make_instance(runtime: &WasmtimeV48Runtime, name: &str)
    -> wasmos_runtime_api::Instance
{
    let bytes = Bytes::from(wat::parse_str(EXPORTER_COMPONENT).unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some(name.to_string()),
    };
    let compiled = runtime
        .compile_component(source, Default::default())
        .await
        .expect("compile");
    let ctx = ExecutionContext::new();
    runtime.instantiate(&compiled, ctx).await.expect("instantiate")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_handle_from_a_rejected_on_b() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .expect("v48 runtime");

    let mut instance_a = make_instance(&runtime, "exporter-a").await;
    let mut instance_b = make_instance(&runtime, "exporter-b").await;

    // Get an ExportHandle from A.
    let handle_a = instance_a
        .get_export("run")
        .await
        .expect("get_export on A");

    // Sanity: calling on A succeeds.
    let out_a = instance_a
        .call_export_handle(&handle_a, &[])
        .await
        .expect("call on A");
    assert_eq!(out_a.len(), 1);
    assert_eq!(out_a[0], Value::U32(42));

    // The security-posture check: calling A's handle on B MUST
    // fail with a clean adapter-level error, not a wasmtime
    // panic or backtrace.
    let err = instance_b
        .call_export_handle(&handle_a, &[])
        .await
        .expect_err("cross-instance ExportHandle must be rejected");
    let msg = format!("{err}");
    assert!(
        msg.contains("different Instance"),
        "expected same-instance-check error, got: {msg}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_handle_same_instance_works() {
    // Baseline: within one instance, get + call round-trips.
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .expect("v48 runtime");
    let mut instance = make_instance(&runtime, "exporter-x").await;

    let handle = instance.get_export("run").await.expect("get_export");
    let out = instance
        .call_export_handle(&handle, &[])
        .await
        .expect("call same-instance");
    assert_eq!(out, vec![Value::U32(42)]);
}
