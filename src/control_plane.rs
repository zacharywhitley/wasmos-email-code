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
use wasmtime_wit_impl::{
    HostState, add_all_to_linker, caps,
    frontend::ControlPlaneFrontend,
    frontend::exports::tegmentum::runtime::types::{Capability, ResourceLimits, Value},
};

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
    // Under `--features wamr`, register host:wamr on the CP linker
    // too. adapter-wamr.wasm imports host:wamr; without this
    // registration those imports get trapped by the next call and
    // adapter-wamr's control/run bodies (once rewritten to delegate)
    // would fault on first invocation.
    #[cfg(feature = "wamr")]
    caps::wamr(&mut linker)
        .map_err(|e| anyhow::anyhow!("adding host:wamr to control-plane linker: {e}"))?;

    // Some control-planes import interfaces the CLI doesn't
    // natively provide. Trap only the not-ours instances (not
    // `wasi:*` nor `host:*` — those are registered above and would
    // double-define).
    trap_non_wasi_host_imports(&mut linker, &component)
        .context("binding non-{wasi,host} control-plane imports as traps")?;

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

/// Trap imports that aren't `wasi:*` or `host:{wasmtime,bootstrap,
/// caps,control-plane}` — the namespaces the CLI already registers.
/// Everything else (notably `host:wamr` on adapter-wamr, plus any
/// future backend-primitive namespace) gets bound to a runtime trap
/// so instantiation succeeds; the trap fires only if the guest
/// actually calls into the un-provided surface.
fn trap_non_wasi_host_imports<T>(
    linker: &mut Linker<T>,
    component: &Component,
) -> anyhow::Result<()> {
    use wasmtime::component::types::ComponentItem;
    let engine = component.engine().clone();
    let ty = component.component_type();
    for (name, extern_) in ty.imports(&engine) {
        // Skip namespaces we know are registered.
        if name.starts_with("wasi:")
            || name.starts_with("host:wasmtime/")
            || name.starts_with("host:bootstrap/")
            || name.starts_with("host:caps/")
            || name.starts_with("host:control-plane/")
        {
            continue;
        }
        // host:wamr is registered when `--features wamr` is on; if
        // that feature is off, we DO want to trap so instantiation
        // succeeds. Compile-time cfg picks the right behavior.
        #[cfg(feature = "wamr")]
        if name.starts_with("host:wamr/") {
            continue;
        }
        match &extern_.ty {
            ComponentItem::ComponentInstance(inst) => {
                let mut inst_linker = linker.instance(name)?;
                let parent = name.to_string();
                for (export_name, export) in inst.exports(&engine) {
                    match &export.ty {
                        ComponentItem::ComponentFunc(_) => {
                            let full = format!("{parent}#{export_name}");
                            inst_linker.func_new(export_name, move |_, _, _, _| {
                                Err(wasmtime::Error::msg(format!(
                                    "unknown import: `{full}` has not been defined"
                                )))
                            })?;
                        }
                        ComponentItem::Resource(_) => {
                            let ty = wasmtime::component::ResourceType::host::<()>();
                            inst_linker.resource(export_name, ty, |_, _| Ok(()))?;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// A backend's advertised identity + feature set. Mirrors the WIT
/// `tegmentum:runtime/info.runtime-info` record but flattened into
/// plain strings for consumers that don't want to depend on the
/// bindgen'd types.
#[derive(Debug, Clone)]
pub struct RuntimeInfo {
    pub name: String,
    pub version: String,
    pub features: Vec<String>,
}

impl RuntimeInfo {
    /// True if the backend advertises `feature`. Feature names are
    /// case-sensitive; see `wit/deps/tegmentum-runtime/info.wit` for
    /// the standard-names table.
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }
}

/// Fetch the control-plane's identity + feature set. Called once
/// after `load()` + `probe()` so the runner can log what backend
/// it's actually running against and refuse manifests that need
/// features this backend doesn't advertise.
pub async fn get_info(cp: &mut LoadedControlPlane) -> Result<RuntimeInfo> {
    let info = cp
        .frontend
        .tegmentum_runtime_info()
        .call_get_info(&mut cp.store)
        .await
        .map_err(|e| anyhow::anyhow!("info.get-info: {e}"))?;
    Ok(RuntimeInfo {
        name: info.name,
        version: info.version,
        features: info.features,
    })
}

/// Route target execution through the loaded control-plane.
///
/// Compiles the target into the control-plane's runtime, instantiates
/// it with the given caps, calls `run`, and returns the s32 exit
/// code. The runner still owns the outer wasmtime; the control-plane
/// component owns the target's engine, store, and instance.
///
/// ## Caveat: what targets this handles
///
/// The target's imports must be satisfiable by the caps list — the
/// adapter's `instance.from-component` calls `grant-cap` per cap on
/// the inner linker, but the granted set is limited to what
/// `wasmtime_wit_impl::apply_named_cap` knows how to map. Targets
/// that import interfaces outside that set (e.g. `host:bootstrap`,
/// `sys:compose/*`) can't yet route through this path.
///
/// Callers should catch errors from this function and fall back to
/// ambient wasmtime for such targets.
pub async fn run_target(
    cp: &mut LoadedControlPlane,
    target_bytes: Vec<u8>,
    caps: &[String],
) -> Result<i32> {
    let control = cp.frontend.tegmentum_runtime_control();
    let limits = ResourceLimits {
        max_memory_bytes: None,
        cycle_budget: None,
    };
    let runtime = control
        .runtime()
        .call_constructor(&mut cp.store, limits)
        .await
        .map_err(|e| anyhow::anyhow!("runtime.new: {e}"))?;

    let component_res = control
        .component()
        .call_from_bytes(&mut cp.store, runtime, &target_bytes)
        .await
        .map_err(|e| anyhow::anyhow!("component.from-bytes call: {e}"))?
        .map_err(|e| anyhow::anyhow!("component.from-bytes: {}", e.message))?;

    let cap_list: Vec<Capability> = caps
        .iter()
        .map(|name| Capability {
            name: name.clone(),
            scope: None,
        })
        .collect();
    let instance = control
        .instance()
        .call_from_component(&mut cp.store, runtime, component_res, &cap_list)
        .await
        .map_err(|e| anyhow::anyhow!("instance.from-component call: {e}"))?
        .map_err(|e| anyhow::anyhow!("instance.from-component: {}", e.message))?;

    let results = control
        .instance()
        .call_invoke(&mut cp.store, instance, &"run".to_string(), &[])
        .await
        .map_err(|e| anyhow::anyhow!("instance.invoke call: {e}"))?
        .map_err(|e| anyhow::anyhow!("instance.invoke: {}", e.message))?;

    match results.first() {
        Some(Value::VI32(n)) => Ok(*n),
        Some(Value::VNull) | None => Ok(0),
        Some(other) => Err(anyhow::anyhow!(
            "target `run` returned unexpected value: {other:?}"
        )),
    }
}
