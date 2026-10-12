//! Smoke test: `add_wasi_nn_to_linker` registers cleanly on a
//! fresh wasmtime component Linker and produces a `WasiNnView`
//! from the built `WasiNnCtx`.  Does NOT drive any inference —
//! that requires a wasm guest.  Purpose is to catch API drift
//! between wasmtime-wasi-nn versions at build time.

use cognition_wasi_nn_native_host_w48::{
    add_wasi_nn_to_linker, default_ctx, WasiNnCtx, WasiNnView,
};
use wasmtime::component::{Linker, ResourceTable};
use wasmtime::{Config, Engine};

struct TestHost {
    table: ResourceTable,
    wasi_nn: WasiNnCtx,
}

fn view(s: &mut TestHost) -> WasiNnView<'_> {
    WasiNnView::new(&mut s.table, &mut s.wasi_nn)
}

#[test]
fn linker_registration_succeeds() {
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).expect("engine");

    let mut linker: Linker<TestHost> = Linker::new(&engine);
    add_wasi_nn_to_linker(&mut linker, view).expect("add_wasi_nn_to_linker");

    // Also prove default_ctx builds — pulls the compile-time
    // backend set (openvino + onnx here) into a live ctx.
    let _ctx: WasiNnCtx = default_ctx();
}
