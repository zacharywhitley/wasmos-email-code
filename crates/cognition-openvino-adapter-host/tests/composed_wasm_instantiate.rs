//! End-to-end feasibility smoke: load the composed
//! `openvino_runtime_component.wasm` (or the wac-plugged
//! `composed_openvino_inference.wasm`) into a wasmtime 48
//! Engine with `wasm_exceptions(true)` and instantiate it.
//!
//! Pass criterion: instantiate succeeds without a wasm trap
//! or a linker miss.  That proves:
//!
//! - The wasm-eh phase-4 emission is compatible with
//!   wasmtime 48's exceptions feature.
//! - All 30 MB of OpenVINO C++ compiles cleanly through
//!   cranelift.
//! - Every `wasi:*` import resolves against wasmtime-wasi 48.
//! - The exported `host:openvino-runtime/runtime@0.1.0`
//!   surface is a valid WIT.
//!
//! Deliberately does NOT drive `tegmentum:ai/inference.load()`
//! from Rust — that needs bindgen against the exported WIT
//! plus a real ONNX fixture + WASI preopen to a model dir.
//! Instantiation alone is the load-bearing feasibility answer
//! for the wasm-eh + wasmtime path.
//!
//! ```text
//! cargo test -p cognition-openvino-adapter-host \
//!     --test composed_wasm_instantiate -- --ignored --nocapture
//! ```

use std::path::PathBuf;

use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::add_to_linker_sync;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

struct TestHost {
    table: ResourceTable,
    wasi: WasiCtx,
}

impl WasiView for TestHost {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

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

    let mut config = Config::new();
    config.wasm_component_model(true);
    // The load-bearing knob — wasm-eh phase-4 required for the
    // 100,880 try_table instructions in the OpenVINO C++ code.
    config.wasm_exceptions(true);
    let engine = Engine::new(&config).expect("engine");

    let t0 = std::time::Instant::now();
    let component = Component::new(&engine, &bytes).expect("Component::new");
    println!("[test] component compile: {:?}", t0.elapsed());

    let mut linker: Linker<TestHost> = Linker::new(&engine);
    add_to_linker_sync(&mut linker).expect("wasmtime-wasi add_to_linker_sync");

    let wasi = WasiCtxBuilder::new()
        .inherit_stdout()
        .inherit_stderr()
        .build();
    let host = TestHost {
        table: ResourceTable::new(),
        wasi,
    };
    let mut store = Store::new(&engine, host);

    let t0 = std::time::Instant::now();
    let _instance = linker
        .instantiate(&mut store, &component)
        .expect("linker.instantiate");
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
fn instantiate_composed_wasi_nn() {
    // The standard wasi:nn variant.  Same 30 MB OpenVINO
    // runtime underneath; different Layer-2 seam on the
    // outside (wasi:nn/{tensor,graph,inference,errors})
    // instead of tegmentum:ai/inference.  Proves the
    // runtime is engine-agnostic at the composition layer
    // — either provider plugs in.
    try_instantiate("composed_openvino_wasi_nn.wasm");
}
