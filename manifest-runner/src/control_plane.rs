//! Control-plane loading and probing.
//!
//! Under the reshaped manifest schema, the `control-plane` component
//! is required. It exports `tegmentum:runtime/{types,control,run}` —
//! the portable runtime frontend that a control-plane component
//! implements over some backend (adapter-wasmtime.wasm over
//! wasmtime, hypothetical adapter-wamr over WAMR, etc.).
//!
//! This module lets the runner:
//!
//! - Compile the control-plane component.
//! - Verify it actually exports `tegmentum:runtime/control`.
//! - Instantiate it via the `ControlPlaneFrontend` bindgen'd from
//!   `wasmtime-wit-impl::frontend`.
//! - Optionally probe the interface by calling `runtime.new` on a
//!   default `resource-limits` value.
//!
//! ## Scope caveat — what this does NOT yet do
//!
//! It does not yet route target execution through the control-
//! plane. The reference adapter-wasmtime's `instance.from-component`
//! creates a fresh `ComponentLinker::new(&engine)` with NO imports
//! registered, so targets that import `host:bootstrap`, `wasi:cli`,
//! `sys:compose`, or anything else can't be instantiated through it.
//! Making the control-plane responsible for END-TO-END target
//! execution — which is what the manifest's schema implies — requires
//! extending `adapter-wasmtime` (and every future backend adapter) to
//! forward per-instance imports through `tegmentum:runtime/control
//! .instance.from-component`'s `caps` argument.
//!
//! Until then, this module provides the CONTROL-PLANE HALF of the
//! swap: the control-plane is loaded, instantiated, and its runtime
//! frontend is reachable from Rust. Target execution still uses the
//! ambient wasmtime path in `lib::run`.

use anyhow::{Context, Result};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wit_impl::{HostState, add_all_to_linker, caps, frontend::ControlPlaneFrontend};

/// A loaded, instantiated control-plane.
///
/// Holds the wasmtime `Store` alongside the `ControlPlaneFrontend`
/// bindings so callers can drive the tegmentum:runtime/control
/// exports without the store handle being lost to lifetimes.
pub struct LoadedControlPlane {
    pub store: Store<HostState>,
    pub frontend: ControlPlaneFrontend,
}

/// Load and instantiate the control-plane component at `path`.
///
/// The linker is granted the full host:wasmtime surface (via
/// `add_all_to_linker`) plus `wasi_p2` — the control-plane is
/// trusted infrastructure and needs both to fulfill its role.
///
/// A caller that wants to actually DRIVE the loaded plane calls
/// `frontend.tegmentum_runtime_control()` and works with the resource
/// types the bindgen emits.
pub async fn load(path: &std::path::Path) -> Result<LoadedControlPlane> {
    let bytes = std::fs::read(path).with_context(|| {
        format!("reading control-plane component {}", path.display())
    })?;

    let engine = Engine::default();
    let component = Component::from_binary(&engine, &bytes)
        .map_err(anyhow::Error::from)
        .context("compiling control-plane component")?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    add_all_to_linker(&mut linker, |s| s)
        .map_err(|e| anyhow::anyhow!("adding host:wasmtime to control-plane linker: {e}"))?;
    caps::wasi_p2(&mut linker)
        .map_err(|e| anyhow::anyhow!("adding wasi:p2 to control-plane linker: {e}"))?;

    let wasi_ctx = wasmtime_wasi::WasiCtxBuilder::new().build();
    let host_state = HostState::with_wasi(wasi_ctx);
    let mut store = Store::new(&engine, host_state);

    let frontend = ControlPlaneFrontend::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context(
            "instantiating control-plane — does it export \
             tegmentum:runtime/{types,control,run}?",
        )?;

    Ok(LoadedControlPlane { store, frontend })
}

/// Probe the control-plane's `tegmentum:runtime/control` interface
/// by calling `runtime.new` with a default `resource-limits`.
///
/// Returns `Ok(())` on success. Useful as an early-warning check that
/// the declared control-plane actually implements the interface and
/// its constructor doesn't trap on default limits — cheaper than
/// discovering the same failure later during actual target execution.
pub async fn probe(cp: &mut LoadedControlPlane) -> Result<()> {
    use wasmtime_wit_impl::frontend::exports::tegmentum::runtime::types::ResourceLimits;
    let control = cp.frontend.tegmentum_runtime_control();
    let default_limits = ResourceLimits {
        max_memory_bytes: None,
        cycle_budget: None,
    };
    let _runtime = control
        .runtime()
        .call_constructor(&mut cp.store, default_limits)
        .await
        .map_err(|e| anyhow::anyhow!("runtime.new: {e}"))?;
    Ok(())
}
