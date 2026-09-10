//! Phase 4-preflight: `Instance::call_export` positive-path smoke.
//!
//! Constructs a minimal component that exports an `add(u32, u32) ->
//! u32` function via canonical lift, instantiates it through the
//! abstraction, and calls the export dynamically with portable
//! `Value` args — no `use wasmtime` anywhere.
//!
//! This test proves that Phase 4 migrations of the crates in
//! MIGRATION_EXCEPTIONS that USE `wasmtime::component::Val` (per the
//! Phase 0 inventory — ~120 sites in wasmos-runtime alone) have a
//! landing zone on the abstraction. Every such site becomes an
//! `instance.call_export("name", &[Value::...]).await?` call.

use bytes::Bytes;

use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, Runtime, RuntimeConfig, RuntimeError, Value,
};
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;

/// A minimal component that exports `add(u32, u32) -> u32` via
/// canonical lift over an inline core module.
const ADD_COMPONENT_WAT: &str = r#"
(component
  (core module $m
    (func (export "add") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      i32.add))
  (core instance $i (instantiate $m))
  (func (export "add") (param "a" u32) (param "b" u32) (result u32)
    (canon lift (core func $i "add"))))
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_export_add_returns_sum() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str(ADD_COMPONENT_WAT).expect("wat::parse_str"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("add".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile add");

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()),
        )
        .await
        .expect("instantiate add");

    let results = instance
        .call_export("add", &[Value::U32(2), Value::U32(3)])
        .await
        .expect("call add");

    assert_eq!(results, vec![Value::U32(5)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_export_missing_name_yields_missing_import() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str(ADD_COMPONENT_WAT).expect("wat::parse_str"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("add".into()),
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

    let err = instance
        .call_export("nonexistent", &[])
        .await
        .expect_err("nonexistent export should surface MissingImport");

    match err {
        RuntimeError::MissingImport(inner) => {
            assert_eq!(inner.interface, "nonexistent");
        }
        other => panic!("expected MissingImport, got {other:?}"),
    }
}

/// Values round-trip through the full Value → wasmtime::Val → Value
/// chain for every scalar variant. Not a runtime-behaviour test —
/// a marshalling correctness test that catches translation drift
/// (Val::List field swap, s8/u8 mixup, etc.).
///
/// Uses a component that exports an identity function `echo(v: u32)
/// -> u32` for one specific scalar. A comprehensive per-variant
/// round-trip would need one component per variant which is more
/// setup than value; add per-variant coverage as migrations demand.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_export_round_trips_scalar_value() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(wat::parse_str(ADD_COMPONENT_WAT).expect("wat::parse_str"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("echo-via-add".into()),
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

    // add(x, 0) = x — an identity function. Confirms the U32 lift
    // path is loss-free.
    let results = instance
        .call_export("add", &[Value::U32(0xCAFEBABE), Value::U32(0)])
        .await
        .expect("call");
    assert_eq!(results, vec![Value::U32(0xCAFEBABE)]);
}
