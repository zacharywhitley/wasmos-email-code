//! The truly-final feasibility test.  Drives an actual
//! wasi:nn/graph::load call through the composed wasi:nn
//! pure-wasm OpenVINO stack from a Rust wasmtime host.
//!
//! Success criteria — either of:
//!
//! - graph::load(bogus bytes, encoding::openvino, target::cpu)
//!   returns a typed error (OpenVINO's parser rejects the
//!   nonsense bytes → propagates up as `error` resource) →
//!   entire round trip works: Rust → wasmtime → wasi:nn
//!   → OpenVINO C++ → error variant → back to Rust.
//! - graph::load(real ONNX, encoding::onnx, target::cpu)
//!   returns Ok(graph) → real model parse succeeded.
//!
//! Either outcome proves the wasm-eh + wasi:* + wasm-side
//! OpenVINO C++ + WIT round trip is fully operational.
//!
//! ```text
//! cargo test -p cognition-openvino-adapter-host \
//!     --test composed_wasm_invoke -- --ignored --nocapture
//! ```

use std::path::PathBuf;

use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::add_to_linker_sync;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Bind against the wasi:nn WIT the composed wasm exports.
// The wasi:nn crate's `ml` world declares the interfaces as
// IMPORTS.  We want them as EXPORTS (that's what the composed
// wasm gives us from the host side).  Inline WIT flips the
// direction.
wasmtime::component::bindgen!({
    inline: r#"
        package cognition:openvino-runtime-test@0.1.0;
        world ml-exports {
            export wasi:nn/tensor@0.2.0-rc-2024-10-28;
            export wasi:nn/graph@0.2.0-rc-2024-10-28;
            export wasi:nn/inference@0.2.0-rc-2024-10-28;
            export wasi:nn/errors@0.2.0-rc-2024-10-28;
        }
    "#,
    path: "../../wit-packages/wasi-nn/wit",
    world: "ml-exports",
});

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

    let mut config = Config::new();
    config.wasm_component_model(true);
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
    let ml = MlExports::instantiate(&mut store, &component, &linker).expect("MlExports::instantiate");
    println!("[test] instantiate:       {:?}", t0.elapsed());

    // Call graph::load with deliberately invalid bytes.
    // OpenVINO's parser will reject them; the wasi:nn guest
    // returns Err(error).  Success criterion: the call
    // round-trips without a wasm trap.  The error resource
    // (opaque handle at this layer) is fine; we're proving
    // the plumbing, not decoding the message.
    let graph_iface = ml.wasi_nn_graph();
    let bogus_bytes: Vec<Vec<u8>> = vec![b"not a real onnx model".to_vec()];
    let t0 = std::time::Instant::now();
    let result = graph_iface.call_load(
        &mut store,
        &bogus_bytes,
        exports::wasi::nn::graph::GraphEncoding::Openvino,
        exports::wasi::nn::graph::ExecutionTarget::Cpu,
    );
    let elapsed = t0.elapsed();

    match result {
        Ok(Ok(_graph_resource)) => {
            panic!("Expected error on nonsense bytes; got Ok — parser bug?");
        }
        Ok(Err(_error_resource)) => {
            println!("[test] graph::load returned typed Err in {:?}", elapsed);
            println!(
                "[test] ROUND TRIP OK: Rust → wasmtime → wasi:nn export → \
                 OpenVINO C++ → error variant → back to Rust"
            );
        }
        Err(trap) => {
            panic!("wasm trap during graph::load: {trap:?}");
        }
    }
}
