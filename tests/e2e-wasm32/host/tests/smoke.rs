//! End-to-end smoke: wasmtime instantiates the composed
//! `wac plug` output and asserts on `smoke.run() == Ok("smoke ok")`.
//!
//! `#[ignore]`d by default because it needs three artefacts the
//! operator must produce once (see the recipe in
//! `wasmos_chronos_e2e_wasm32_host::skip_message`). The test still
//! runs in CI once the fixture exists — a green run is the
//! guarantor that the WIT-imported `WitSqliteStore` +
//! `WitSqliteGrantStore` code paths inside `wasmos-chronos` and
//! `wasmos-capability-authority` are actually exercised against a
//! real sqlink runtime component.
//!
//! Uses `wasmtime::component::bindgen!` on the exact same
//! `smoke-world` the guest declares in
//! `../guest/wit/world.wit` — so the world file is the single
//! source of truth for the smoke interface.

use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

// Bindgen against the guest's exported world. `path` is relative
// to this file's parent (`tests/`), so we point up into `guest/wit`.
// wasmtime 47 accepts async config per-import/export (not the older
// `async: true`). We only export `smoke.run` and take no host-side
// imports beyond WASI (added via `add_to_linker_async` below), so
// `exports: { default: async }` is the whole ask.
wasmtime::component::bindgen!({
    path: "../guest/wit",
    world: "smoke-world",
    exports: { default: async },
});

// -----------------------------------------------------------------
// Host state — WASI view over a resource table + a WasiCtx.
// -----------------------------------------------------------------

struct HostState {
    table: ResourceTable,
    wasi: WasiCtx,
}

impl HostState {
    fn new() -> Self {
        Self {
            table: ResourceTable::new(),
            wasi: WasiCtx::builder()
                .inherit_stdio()
                .inherit_env()
                .build(),
        }
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

// -----------------------------------------------------------------
// The smoke
// -----------------------------------------------------------------

#[tokio::test]
#[ignore = "requires the composed fixture; see fixture skip-message for the wac plug recipe"]
async fn smoke_wit_sqlite_store_roundtrip() {
    let fixture = wasmos_chronos_e2e_wasm32_host::fixture_path();
    if !fixture.exists() {
        panic!("{}", wasmos_chronos_e2e_wasm32_host::skip_message(&fixture));
    }

    // wasmtime 47 has async support unconditionally on; the older
    // `Config::async_support(true)` is deprecated and a no-op. A
    // default `Config` is enough.
    let engine = Engine::new(&Config::new()).expect("build wasmtime engine");

    let component =
        Component::from_file(&engine, &fixture).expect("load composed component from fixture");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .expect("wire wasi:cli / wasi:filesystem / wasi:io / wasi:clocks / wasi:random into linker");

    let mut store = Store::new(&engine, HostState::new());

    let smoke_world = SmokeWorld::instantiate_async(&mut store, &component, &linker)
        .await
        .expect("instantiate composed smoke-world component");

    let result = smoke_world
        .wasmos_chronos_e2e_smoke_smoke()
        .call_run(&mut store)
        .await
        .expect("wasmtime failed to call smoke.run");

    match result {
        Ok(msg) => assert_eq!(
            msg, "smoke ok",
            "smoke.run() returned Ok but with unexpected payload: {msg}"
        ),
        Err(e) => panic!(
            "smoke.run() returned Err({e}); the wasm-guest reports the failing step \
             (`open`, `create_job`, `get_job`, `mismatch`, `grant_*`) as the prefix"
        ),
    }
}
