//! End-to-end feasibility smoke: load the composed
//! `openvino_runtime_component.wasm` (or the wac-plugged
//! `composed_openvino_inference.wasm`) via the ADR-0029
//! abstraction surface (`SelectedSyncRuntime` +
//! `ExecutionContext` with `WasiEnvironment`) and instantiate
//! it.
//!
//! Pass criterion: instantiate succeeds without a wasm trap
//! or a linker miss.  That proves:
//!
//! - The wasm-eh phase-4 emission is compatible with the
//!   wasmtime 48 adapter's exceptions feature.
//! - All 30 MB of OpenVINO C++ compiles cleanly through
//!   cranelift (via the selector's wasmtime-lts facade).
//! - Every `wasi:*` import resolves against the
//!   `WasiEnvironment` default satisfiers.
//! - The exported `host:openvino-runtime/runtime@0.1.0`
//!   surface is a valid WIT.
//!
//! Migrated 2026-10-12 off raw `wasmtime::Engine` + `Linker`
//! + `wasmtime-wasi` triad onto the ADR-0029 abstraction;
//! same shape as the migrated host_session_smoke sibling.
//!
//! ```text
//! cargo test -p cognition-openvino-adapter-host \
//!     --test composed_wasm_instantiate -- --ignored --nocapture
//! ```

use std::path::PathBuf;

use wasmos_runtime_api::{
    config::OptimizationLevel, wasi::WasiEnvironment, CompileOptions, ComponentSource,
    ExecutionContext, HostImports, RuntimeConfig,
};
use wasmos_runtime_select::SelectedSyncRuntime;

fn artifact_path(basename: &str) -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .join("../openvino-runtime-wasm-component/build")
        .join(basename)
}

fn try_instantiate(basename: &str) {
    let path = artifact_path(basename);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "artifact at {} not readable: {e}.  Run:\n\
             bash crates/openvino-runtime-wasm-component/build.sh\n\
             bash crates/openvino-runtime-wasm-component/compose.sh",
            path.display()
        )
    });
    println!(
        "[test] {}: {} bytes ({:.1} MB)",
        basename,
        bytes.len(),
        bytes.len() as f64 / 1024.0 / 1024.0
    );

    // wasm-eh phase-4 is the load-bearing knob — required for
    // the 100,880 try_table instructions in the OpenVINO C++
    // code.  The abstraction's `with_wasm_exceptions(true)`
    // forwards to the v48 adapter's wasm_exceptions config.
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config).expect("SelectedSyncRuntime::new");

    let t0 = std::time::Instant::now();
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::from(bytes),
                name: Some(basename.into()),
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
    let _instance = runtime
        .instantiate(&component, ctx)
        .expect("runtime.instantiate");
    println!("[test] instantiate:       {:?}", t0.elapsed());
    println!(
        "[test] {} OK — every wasi:* import resolved + wasm-eh accepted",
        basename
    );
}

#[test]
#[ignore = "requires built composed wasm artifacts"]
fn instantiate_runtime_only() {
    try_instantiate("openvino_runtime_component.wasm");
}

#[test]
#[ignore = "requires built composed wasm artifacts"]
fn instantiate_composed_tegmentum_ai_inference() {
    try_instantiate("composed_openvino_inference.wasm");
}

#[test]
#[ignore = "requires built composed wasm artifacts"]
fn instantiate_openvino_adapter_component() {
    // "The OpenVINO adapter as a wasi:nn-exporting component" IS
    // composed_openvino_wasi_nn.wasm (openvino_runtime_component +
    // wasi-nn-openvino-component via wac plug). The migration commit
    // kept the three test shapes but left this one pointing at an
    // aspirational `openvino-adapter.wasm` output that no compose
    // recipe ever produced.
    try_instantiate("composed_openvino_wasi_nn.wasm");
}
