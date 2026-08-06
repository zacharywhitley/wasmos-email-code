//! Native wasmtime driver for the browser-delegate end-to-end
//! smoke (ADR-0015 §Rollout S7 real-transport landing).
//!
//! # What this harness proves
//!
//! `browser-wasi` Phase 2 backs `wasi:http/outgoing-handler` via
//! `browser:fetch`; `wasmtime-wasi-http` backs the same interface
//! via a native reqwest-style HTTP client. Both satisfy the same
//! WIT contract, so a wasm-guest that imports
//! `wasi:http/outgoing-handler` runs verbatim under either. Proving
//! the delegate's wire path end-to-end under wasmtime proves the
//! `browser-wasi` path modulo the backing transport — a legitimate
//! integration smoke without a browser runtime.
//!
//! # Helpers exposed
//!
//! - [`fixture_path`] — canonical location of the composed guest
//!   `.wasm` (produced by the operator recipe in `../README.md`).
//! - [`skip_message`] — the "regenerate the fixture" hint the
//!   integration test in `tests/smoke.rs` prints when the fixture
//!   is missing, so `cargo test` output has one canonical recipe.
//! - [`run_smoke_against_fixture`] — end-to-end orchestration:
//!   spawns the server on a random loopback port with a fresh
//!   `InMemoryStore`, instantiates the guest, calls
//!   `smoke.run(base-url)`, propagates the guest's `Result`, and
//!   returns the store handle so the caller can assert on the
//!   post-smoke state.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::p2::{WasiHttpCtxView, WasiHttpView};
use wasmtime_wasi_http::WasiHttpCtx;

use wasmos_chronos::store::{ChronosStore, InMemoryStore};

// Bindgen against the guest's exported world. `path` is relative
// to this file's parent (`src/`), so we point up into
// `../guest/wit`. wasmtime 47 accepts async config per-import/export
// (not the older `async: true`). We only export `smoke.run` and
// take no host-side imports beyond WASI (added via
// `add_to_linker_async` below) + WASI-HTTP (added via
// `wasmtime_wasi_http::p2::add_only_http_to_linker_async`), so
// `exports: { default: async }` is the whole ask.
wasmtime::component::bindgen!({
    path: "../guest/wit",
    world: "smoke-world",
    exports: { default: async },
});

// -----------------------------------------------------------------
// Fixture-path helpers.
// -----------------------------------------------------------------

/// Absolute path to the composed guest fixture. The operator recipe
/// in `../README.md` writes to exactly this location.
#[must_use]
pub fn fixture_path() -> PathBuf {
    // CARGO_MANIFEST_DIR = tests/e2e-browser-delegate/host/
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // tests/e2e-browser-delegate/
    p.push("fixtures/e2e-browser-delegate-guest.wasm");
    p
}

/// Hint printed by the smoke `#[test]` when the fixture is missing.
/// Duplicates the recipe from `../README.md` so `cargo test` output
/// is enough for an operator to unstick themselves without reading
/// a second file.
#[must_use]
pub fn skip_message(fixture: &Path) -> String {
    format!(
        "missing browser-delegate guest fixture at {}. Regenerate via:\n\
         \n\
         cargo build --manifest-path tests/e2e-browser-delegate/guest/Cargo.toml \\\n\
         \x20\x20--target wasm32-wasip2 --release\n\
         cp tests/e2e-browser-delegate/guest/target/wasm32-wasip2/release/\\\n\
wasmos_chronos_browser_delegate_e2e_guest.wasm \\\n\
         \x20\x20{}\n\
         cargo test --manifest-path tests/e2e-browser-delegate/host/Cargo.toml\n\
         \n\
         Full context: tests/e2e-browser-delegate/README.md\n\
         Related docs:\n\
         \x20 - crates/wasmos-chronos-browser-delegate/README.md — the wasm-guest client\n\
         \x20 - crates/wasmos-chronos-http-server/README.md — the axum server counterpart\n\
         \x20 - docs/adr/0015-chronos-scheduler.md §Rollout S7",
        fixture.display(),
        fixture.display(),
    )
}

// -----------------------------------------------------------------
// Host state — implements WasiView + WasiHttpView.
// -----------------------------------------------------------------

struct HostState {
    table: ResourceTable,
    wasi: WasiCtx,
    http: WasiHttpCtx,
}

impl HostState {
    fn new() -> Self {
        Self {
            table: ResourceTable::new(),
            wasi: WasiCtxBuilder::new().inherit_stdio().inherit_env().build(),
            http: WasiHttpCtx::new(),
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

impl WasiHttpView for HostState {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: wasmtime_wasi_http::p2::default_hooks(),
        }
    }
}

// -----------------------------------------------------------------
// The end-to-end orchestration.
// -----------------------------------------------------------------

/// Handle to the running smoke — the fresh `InMemoryStore` the
/// server is backed by, exposed so callers can assert on the state
/// left behind after `smoke.run` returned.
pub struct SmokeOutcome {
    /// The wasm-guest's return value verbatim. `Ok("smoke ok")` on
    /// success; on failure the string names the failing step
    /// (`create-job`, `get-job`, `list-jobs`, `mismatch`,
    /// `list-empty`) — see the guest's rustdoc.
    pub guest_result: Result<String, String>,
    /// The in-memory backing store the server used. Read after the
    /// guest returns to cross-check that mutations landed.
    pub store: Arc<InMemoryStore>,
}

/// Spawn the axum server on a random loopback port with a fresh
/// `InMemoryStore`, instantiate the guest at `fixture` under a
/// `WasiCtx` + `WasiHttpCtx`, and call `smoke.run(base-url)`. The
/// returned [`SmokeOutcome`] carries the guest's `Result` plus the
/// backing store for post-smoke inspection.
///
/// # Errors
///
/// Anything that goes wrong wiring wasmtime or booting the server
/// surfaces as an `anyhow::Error`. A guest-side failure (`Err(_)`
/// from `smoke.run`) is NOT an error at this layer — it flows out
/// through [`SmokeOutcome::guest_result`] so the caller can decide
/// how to phrase the assertion.
pub async fn run_smoke_against_fixture(fixture: &Path) -> Result<SmokeOutcome> {
    // 1. Server side: bind a loopback port, hand the socket to
    //    axum, keep the store for post-smoke inspection.
    let store: Arc<InMemoryStore> = Arc::new(InMemoryStore::new());
    let store_dyn: Arc<dyn ChronosStore> = store.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind loopback for chronos-http-server")?;
    let addr = listener.local_addr().context("read local_addr")?;
    let base_url = format!("http://{addr}");
    tokio::spawn(async move {
        // Server exits when the last listener client drops; we
        // deliberately ignore the exit error — the test outcome is
        // owned by the guest's return value.
        let _ = wasmos_chronos_http_server::serve(store_dyn, listener).await;
    });

    // 2. Wasmtime engine + component. wasmtime 47 has async support
    //    unconditionally on; a default `Config` suffices. wasmtime's
    //    `Error` type does NOT impl `std::error::Error` in 47 (it
    //    wraps anyhow internally rather than being re-exported), so
    //    `anyhow::Context::context` does not chain — we surface the
    //    wasmtime error text via `map_err` + `anyhow!` instead.
    let engine = Engine::new(&Config::new())
        .map_err(|e| anyhow!("build wasmtime engine: {e}"))?;
    let component = Component::from_file(&engine, fixture)
        .map_err(|e| anyhow!("load composed guest component: {e}"))?;

    // 3. Linker: WASI (cli/filesystem/io/clocks/random) + WASI-HTTP.
    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .map_err(|e| anyhow!("add wasi:cli/filesystem/io/clocks/random to linker: {e}"))?;
    wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
        .map_err(|e| anyhow!("add wasi:http/outgoing-handler + wasi:http/types to linker: {e}"))?;

    let mut store_ctx = Store::new(&engine, HostState::new());

    let smoke_world = SmokeWorld::instantiate_async(&mut store_ctx, &component, &linker)
        .await
        .map_err(|e| anyhow!("instantiate composed smoke-world component: {e}"))?;

    // 4. Call smoke.run(base). The guest posts back into `base_url`
    //    via wasi:http/outgoing-handler, which wasmtime-wasi-http
    //    turns into real hyper calls that hit the axum server we
    //    spawned in step 1. The store handle is on the same
    //    process, so the post-smoke assertion in the caller sees
    //    the mutation directly.
    let guest_result = smoke_world
        .wasmos_chronos_browser_delegate_smoke_smoke()
        .call_run(&mut store_ctx, &base_url)
        .await
        .map_err(|e| anyhow!("wasmtime failed to call smoke.run: {e}"))?;

    Ok(SmokeOutcome {
        guest_result,
        store,
    })
}
