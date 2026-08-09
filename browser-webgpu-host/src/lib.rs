//! Standalone wasmtime host for `browser:webgpu@0.8.0`.
//!
//! Public surface:
//! - [`HostState`] — the per-store state a wasmtime `Linker` binds
//!   `browser:webgpu` imports against, plus the WASI plumbing needed
//!   to run `wasi:cli/run` components.
//! - [`add_to_linker`] — one call wires every `browser:webgpu`
//!   interface + its resource traits into a `Linker`.
//! - [`run_component`] — convenience entry that loads a component
//!   file, links WASI + browser:webgpu, and runs its `wasi:cli/run`
//!   export to completion. The standalone binary in `src/main.rs`
//!   is a thin CLI wrapper around this function.
//!
//! No method is implemented at scaffold time — every WIT call traps
//! with `unimplemented!()`. See `src/impls/` for the per-method
//! roadmap.

pub mod bindings;
pub mod handle_table;
pub mod impls;

use std::path::Path;

use anyhow::Result;
use wasmtime::component::{Component, Linker, ResourceTable};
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

/// Wire every `browser:webgpu@0.8.0` interface + its resource-drop
/// slots into a wasmtime component `Linker`.
pub fn add_to_linker<T>(linker: &mut Linker<T>) -> Result<()>
where
    T: AsMut<HostState> + Send + 'static,
{
    // The bindgen macro generates `linker::add_to_linker` — but it
    // hardcodes the store-state type parameter. Rather than force
    // callers to hold `HostState` as their whole store payload, this
    // shim exposes a projection: callers embed `HostState` and
    // implement `AsMut<HostState>` for their wrapper.
    //
    // Concrete wiring lands with the trait impls in M18.5. Compiles
    // as a no-op today so downstream code can build against a stable
    // signature.
    let _ = linker;
    Ok(())
}

/// Load a `.wasm` component from disk and run it to completion.
/// Placeholder implementation — the wasi + browser:webgpu link steps
/// land in M18.7 alongside the standalone binary's real logic.
pub fn run_component(engine: &Engine, path: impl AsRef<Path>) -> Result<()> {
    let path_ref = path.as_ref();
    let component = Component::from_file(engine, path_ref)
        .map_err(|e| anyhow::anyhow!("loading component {path_ref:?}: {e}"))?;
    let mut store: Store<HostState> = Store::new(engine, HostState::new());
    let linker: Linker<HostState> = Linker::new(engine);
    let _instance = linker
        .instantiate(&mut store, &component)
        .map_err(|e| anyhow::anyhow!("instantiating component: {e}"))?;
    // M18.7: invoke wasi:cli/run's `run()` export here.
    anyhow::bail!("wasi:cli/run invocation not implemented (M18.7)")
}
