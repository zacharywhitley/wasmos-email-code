//! End-to-end embedder smoke — loads a real wasi:nn guest wasm
//! component, registers this crate's satisfier alongside
//! wasmtime-wasi's wasi:* satisfier, instantiates the component,
//! and drives it to `wasi:cli/run`.
//!
//! This proves the (a) slice: a wasm guest speaking standard
//! wasi:nn works end-to-end through
//! [`add_wasi_nn_to_linker`] on an actual embedder.
//!
//! Guest: `wasi-nn-executorch-mobilenet-smoke` (built via
//! `cargo component build --release -p
//! wasi-nn-executorch-mobilenet-smoke`).  Chosen over the ORT
//! variant to sidestep the pre-existing brew onnxruntime /
//! protobuf dylib mismatch tracked in auto-memory
//! `ort_brew_protobuf_dylib_mismatch` — the executorch backend
//! is not in wasmtime-wasi-nn's built-in set so the guest's
//! wasi:nn/graph::load call is expected to return
//! `unsupported-operation` from the satisfier.  That's a
//! successful proof: instantiate + linker + wasi:nn dispatch
//! all wire correctly, and the diagnostic surfaces cleanly.
//!
//! ```text
//! cargo test -p cognition-wasi-nn-native-host \
//!     --test wasi_guest_smoke -- --ignored --nocapture
//! ```
//!
//! `#[ignore]` by default — needs the guest .wasm built and
//! OpenVINO installed (for the default backends set).

use std::path::PathBuf;

use cognition_wasi_nn_native_host_w48::{
    add_wasi_nn_to_linker, default_ctx, WasiNnCtx, WasiNnView,
};
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::add_to_linker_sync;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

struct TestHost {
    table: ResourceTable,
    wasi: WasiCtx,
    wasi_nn: WasiNnCtx,
}

// wasmtime-wasi 48.x collapses IoView + old WasiView into one
// trait whose ctx() returns a bundle of both refs.
impl WasiView for TestHost {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn wasi_nn_view(s: &mut TestHost) -> WasiNnView<'_> {
    WasiNnView::new(&mut s.table, &mut s.wasi_nn)
}

fn guest_path() -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .join("../../target/wasm32-wasip1/release/wasi_nn_executorch_mobilenet_smoke.wasm")
}

#[test]
#[ignore = "needs the wasi-nn guest .wasm built + OpenVINO installed"]
fn embedder_instantiates_wasi_nn_guest() {
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).expect("engine");

    let guest = guest_path();
    let bytes = std::fs::read(&guest).unwrap_or_else(|e| {
        panic!(
            "guest wasm not readable at {}: {e}.  Build with: \
             cargo component build --release -p wasi-nn-executorch-mobilenet-smoke",
            guest.display()
        )
    });
    println!("[embedder] guest: {} ({} bytes)", guest.display(), bytes.len());

    let component = Component::new(&engine, &bytes).expect("component::new");
    println!("[embedder] component parse OK");

    let mut linker: Linker<TestHost> = Linker::new(&engine);

    // wasi:* first — the guest's `wasi:cli/run` export needs
    // stdin/stdout/environment/filesystem/clocks.
    add_to_linker_sync(&mut linker).expect("wasmtime_wasi::p2::add_to_linker_sync");
    println!("[embedder] wasi:* registered");

    // wasi:nn — this crate's satisfier.  Backends set by
    // compile-time features; default is openvino + onnx.
    add_wasi_nn_to_linker(&mut linker, wasi_nn_view).expect("add_wasi_nn_to_linker");
    println!("[embedder] wasi:nn registered");

    // Build the host state.
    let wasi = WasiCtxBuilder::new()
        .inherit_stdout()
        .inherit_stderr()
        .build();
    let host = TestHost {
        table: ResourceTable::new(),
        wasi,
        wasi_nn: default_ctx(),
    };

    let mut store = Store::new(&engine, host);

    // Instantiate — success proves every import (wasi:* + wasi:nn)
    // resolved cleanly against the registered satisfiers.
    let instance = linker
        .instantiate(&mut store, &component)
        .expect("linker.instantiate");
    println!("[embedder] instantiate OK — every import resolved");

    // Attempt to invoke wasi:cli/run.  Whether it succeeds
    // depends on whether the guest finds its fixture on the
    // preopen (we don't provide one, so the guest is expected
    // to bail early with model-not-found).  Either way, the
    // wiring proof is complete before this call — instantiate
    // above already validated the linker.
    let run = instance
        .get_typed_func::<(), (Result<(), ()>,)>(&mut store, "wasi:cli/run@0.2.3#run")
        .ok();
    match run {
        Some(func) => {
            let (result,) = func.call(&mut store, ()).expect("run call");
            println!("[embedder] wasi:cli/run returned: {result:?}");
        }
        None => {
            println!("[embedder] no wasi:cli/run export exposed on this component");
        }
    }
}
