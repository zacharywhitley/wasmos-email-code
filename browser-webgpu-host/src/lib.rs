//! Standalone wasmtime host for `browser:webgpu@0.8.0`.
//!
//! Public surface:
//! - [`HostState`] — the per-store state a wasmtime `Linker` binds
//!   `browser:webgpu` imports against, plus the WASI plumbing needed
//!   to run `wasi:cli/run` components.
//! - [`add_to_linker`] — one call wires every `browser:webgpu`
//!   interface + its resource traits into a `Linker`, alongside the
//!   `wasi:cli`/`wasi:io`/`wasi:filesystem`/… surface needed by
//!   command-shaped components.
//! - [`run_component`] — convenience entry that loads a component
//!   file, links WASI + browser:webgpu, and runs its `wasi:cli/run`
//!   export to completion. The standalone binary in `src/main.rs`
//!   is a thin CLI wrapper around this function.
//!
//! Every WIT method on `browser:webgpu/gpu@0.8.0` that the compute
//! tier of cognition's inference lane exercises is implemented against
//! `wgpu` 26 (see [`impls`]). Render-path methods remain
//! `unimplemented!()` — those fill in when VTK drives the render lane.

pub mod bindings;
pub mod handle_table;
pub mod impls;

use std::path::Path;

use anyhow::{Context, Result};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

/// Per-store state. Carries the WIT resource table + wgpu instance
/// (via [`handle_table::GpuState`]) alongside the WASI context that
/// `wasi:cli/run` needs.
pub struct HostState {
    pub gpu: handle_table::GpuState,
    pub wasi: WasiCtx,
    pub wasi_table: ResourceTable,
}

impl Default for HostState {
    fn default() -> Self {
        Self::new()
    }
}

impl HostState {
    pub fn new() -> Self {
        let wasi = WasiCtxBuilder::new().inherit_stdio().inherit_env().build();
        Self {
            gpu: handle_table::GpuState::new(),
            wasi,
            wasi_table: ResourceTable::new(),
        }
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.wasi_table,
        }
    }
}

/// Wire only `browser:webgpu@0.8.0` (types + gpu, including every
/// resource-drop slot) into a wasmtime component `Linker`.
///
/// Split out from [`add_to_linker`] so callers that only satisfy the
/// browser:webgpu surface — e.g. unit tests loading a guest component
/// that imports gpu but does not link WASI — can skip the WASI wire-up.
pub fn add_webgpu_to_linker(linker: &mut Linker<HostState>) -> Result<()> {
    bindings::Linker::add_to_linker::<HostState, HasSelf<HostState>>(linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("wiring browser:webgpu@0.8.0 into linker")
}

/// Wire every host interface a `wasi:cli/command` + `browser:webgpu`
/// consumer imports into a wasmtime component `Linker`:
///
/// - `wasi:cli/*`, `wasi:io/*`, `wasi:filesystem/*`, `wasi:clocks/*`,
///   `wasi:random/*`, `wasi:sockets/*` — via
///   [`wasmtime_wasi::p2::add_to_linker_sync`], matching the
///   synchronous execution model documented in
///   [`crate::run_component`].
/// - `browser:webgpu/types@0.8.0` and `browser:webgpu/gpu@0.8.0` —
///   via [`add_webgpu_to_linker`], which registers each free function
///   and every resource-drop slot for the 20 WIT resources declared
///   in `browser:webgpu/gpu`.
pub fn add_to_linker(linker: &mut Linker<HostState>) -> Result<()> {
    wasmtime_wasi::p2::add_to_linker_sync(linker)
        .map_err(anyhow::Error::from)
        .context("wiring wasi:cli/wasi:io/wasi:filesystem into linker")?;
    add_webgpu_to_linker(linker)
}

/// Load a `.wasm` component from disk, link WASI + `browser:webgpu`,
/// and run its `wasi:cli/run` export to completion.
///
/// Returns `Ok(())` when the guest's `run` exits normally.
/// Returns `Err(_)` when the guest returns the error variant or when
/// the host trapped during execution — the caller (typically
/// [`main`](../browser_webgpu_host/fn.main.html)) picks an exit code
/// from the returned `Result`.
///
/// Execution is synchronous end-to-end: this crate's async choice is
/// block-on-completion (see the README `Async model` section), so the
/// wasmtime store is configured without async support and WASI is
/// wired via the sync bindings.
pub fn run_component(engine: &Engine, path: impl AsRef<Path>) -> Result<()> {
    let path_ref = path.as_ref();
    let component = Component::from_file(engine, path_ref)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {path_ref:?}"))?;
    let mut linker: Linker<HostState> = Linker::new(engine);
    add_to_linker(&mut linker)?;
    let mut store: Store<HostState> = Store::new(engine, HostState::new());
    let command = wasmtime_wasi::p2::bindings::sync::Command::instantiate(
        &mut store, &component, &linker,
    )
    .map_err(anyhow::Error::from)
    .context("instantiating wasi:cli/command component")?;
    let program_result = command
        .wasi_cli_run()
        .call_run(&mut store)
        .map_err(anyhow::Error::from)
        .context("invoking wasi:cli/run.run()")?;
    program_result.map_err(|()| {
        anyhow::anyhow!("guest program returned Err(()) from wasi:cli/run.run()")
    })
}
