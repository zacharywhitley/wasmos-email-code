//! The truly-final feasibility test.  Drives an actual
//! wasi:nn/graph::load call through the composed wasi:nn
//! pure-wasm OpenVINO stack via the ADR-0029 abstraction
//! (SelectedSyncRuntime + call_export).
//!
//! Success criteria — either of:
//!
//! - graph::load(bogus bytes, encoding::openvino, target::cpu)
//!   returns a typed error (OpenVINO's parser rejects the
//!   nonsense bytes → propagates up as `error` resource) →
//!   entire round trip works: Rust → abstraction → wasi:nn
//!   → OpenVINO C++ → error variant → back to Rust.
//! - graph::load(real ONNX, encoding::onnx, target::cpu)
//!   returns Ok(graph) → real model parse succeeded.
//!
//! Either outcome proves the wasm-eh + wasi:* + wasm-side
//! OpenVINO C++ + WIT round trip is fully operational.
//!
//! Migrated 2026-10-12 off raw wasmtime + inline bindgen onto
//! the ADR-0029 abstraction surface — `instance.call_export`
//! with hand-marshalled `Value`s replaces the typed
//! `graph_iface.call_load(...)` accessor.
//!
//! ```text
//! cargo test -p cognition-openvino-adapter-host \
//!     --test composed_wasm_invoke -- --ignored --nocapture
//! ```

use std::path::PathBuf;

use wasmos_runtime_api::{
    config::OptimizationLevel, wasi::WasiEnvironment, CompileOptions, ComponentSource,
    ExecutionContext, HostImports, RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

fn composed_wasi_nn_path() -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .join("../openvino-runtime-wasm-component/build/composed_openvino_wasi_nn.wasm")
}

#[test]
#[ignore = "requires built composed_openvino_wasi_nn.wasm"]
fn round_trip_graph_load_invalid_bytes() {
    let path = composed_wasi_nn_path();
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "artifact at {} not readable: {e}.  Run:\n\
             bash crates/openvino-runtime-wasm-component/build.sh\n\
             bash crates/openvino-runtime-wasm-component/compose.sh",
            path.display()
        )
    });

    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config).expect("SelectedSyncRuntime::new");

    let t0 = std::time::Instant::now();
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::from(bytes),
                name: Some("composed_openvino_wasi_nn".into()),
            },
            CompileOptions::default(),
        )
        .expect("compile_component");
    println!("[test] component compile: {:?}", t0.elapsed());

    let wasi = WasiEnvironment::default().inherit_stdout().inherit_stderr();
    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(HostImports::new());

    let t0 = std::time::Instant::now();
    let mut instance = runtime
        .instantiate(&component, ctx)
        .expect("runtime.instantiate");
    println!("[test] instantiate:       {:?}", t0.elapsed());

    // Hand-marshall wasi:nn/graph::load args onto Value:
    //   graph-builder-array: list<list<u8>>
    //   encoding: graph-encoding (enum)
    //   target: execution-target (enum)
    let bogus: Vec<Value> = b"not a real onnx model"
        .iter()
        .map(|b| Value::U8(*b))
        .collect();
    let builders = Value::List(vec![Value::List(bogus)]);
    let encoding = Value::Enum("openvino".into());
    let target = Value::Enum("cpu".into());

    let t0 = std::time::Instant::now();
    let returned = instance
        .call_export(
            "wasi:nn/graph@0.2.0-rc-2024-10-28#load",
            &[builders, encoding, target],
        )
        .expect("call_export");
    let elapsed = t0.elapsed();

    // Expected shape: `result<graph, error>` → Value::Result(_).
    // graph + error are resources; we only need the arm, not the handle.
    let out = returned.into_iter().next().expect("one return value");
    match out {
        Value::Result(Ok(_graph_resource)) => {
            panic!("Expected error on nonsense bytes; got Ok — parser bug?");
        }
        Value::Result(Err(_error_resource)) => {
            println!("[test] graph::load returned typed Err in {:?}", elapsed);
            println!(
                "[test] ROUND TRIP OK: Rust → abstraction → wasi:nn export → \
                 OpenVINO C++ → error variant → back to Rust"
            );
        }
        other => {
            panic!("expected Value::Result, got {other:?}");
        }
    }
}
