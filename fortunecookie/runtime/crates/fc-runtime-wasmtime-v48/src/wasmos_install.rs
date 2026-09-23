//! ADR-0029 §Slice-4 — install the runtime-neutral FortuneCookie
//! sibling-package hosts (from `fc-runtime-host`) onto a
//! caller-owned `wasmtime::component::Linker`.
//!
//! Retiring the `wasmtime::component::bindgen!` invocation for the
//! four FortuneCookie sibling-package interfaces requires two moves:
//!
//! 1. Reduce (or replace) the bindgen! world so it stops generating
//!    Host traits for the interface(s) being migrated.
//! 2. Install those interfaces onto the wasmtime linker via the
//!    wasmos-native path — the sync-bridge public entry points in
//!    [`wasmos_runtime_wasmtime_v48`].
//!
//! The two moves happen interface-by-interface so a partial slice can
//! land without disturbing the bindgen! generation for the interfaces
//! that haven't migrated yet. Each `install_*_via_wasmos` helper
//! below satisfies one interface; the executor's linker setup calls
//! whichever helpers correspond to interfaces the reduced bindgen!
//! world has excluded.
//!
//! # Slice ordering
//!
//! - **Slice 4a (this file, landed 2026-09-23)** — helpers compile
//!   as parallel infrastructure. Not called from the executor yet.
//! - **Slice 4b** — reduce the bindgen! world to exclude grants,
//!   registry, and signatures. Call
//!   [`install_grants_via_wasmos`], [`install_registry_via_wasmos`],
//!   and [`install_signatures_via_wasmos`] from the executor's
//!   linker setup. Delete the three bindgen-generated `Host` trait
//!   impls.
//! - **Slice 4c** — reduce the bindgen! world further to exclude
//!   `fortunecookie:types/context`. Call
//!   [`install_context_via_wasmos`]. Delete the bindgen-generated
//!   `HostCtx` + `Host` trait impls. Special care: the ctx resource
//!   was previously wired through wasmtime's `ResourceTable`; the
//!   wasmos path uses a per-instance side table inside `CtxHost`
//!   with the resource-drop hook removing the entry.

use std::sync::Arc;

use fc_runtime_host::{
    CtxHost, GrantsHost, RegistryHost, SignaturesHost, CONTEXT_INTERFACE_NAME,
    GRANTS_INTERFACE_NAME, REGISTRY_INTERFACE_NAME, SIGNATURES_INTERFACE_NAME,
};
use wasmos_runtime_api::{RuntimeResult, SyncHostCall};
use wasmos_runtime_wasmtime_v48::{sync_bridge, sync_bridge_resource};
use wasmtime::component::{Component, Linker};

/// Install `fortunecookie:authorization/grants@0.1.0` onto `linker`
/// via the wasmos sync stateless bridge.
///
/// No-op when the component doesn't import the interface — the
/// bridge inspects `component`'s imports and skips silently.
pub fn install_grants_via_wasmos<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    host: GrantsHost,
) -> RuntimeResult<()> {
    sync_bridge::install_stateless_host_call(
        engine,
        linker,
        component,
        GRANTS_INTERFACE_NAME,
        Arc::new(host) as Arc<dyn SyncHostCall>,
    )
}

/// Install `fortunecookie:broker/registry@0.1.0` onto `linker` via
/// the wasmos sync stateless bridge.
pub fn install_registry_via_wasmos<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    host: RegistryHost,
) -> RuntimeResult<()> {
    sync_bridge::install_stateless_host_call(
        engine,
        linker,
        component,
        REGISTRY_INTERFACE_NAME,
        Arc::new(host) as Arc<dyn SyncHostCall>,
    )
}

/// Install `fortunecookie:evidence/signatures@0.1.0` onto `linker`
/// via the wasmos sync stateless bridge.
pub fn install_signatures_via_wasmos<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    host: SignaturesHost,
) -> RuntimeResult<()> {
    sync_bridge::install_stateless_host_call(
        engine,
        linker,
        component,
        SIGNATURES_INTERFACE_NAME,
        Arc::new(host) as Arc<dyn SyncHostCall>,
    )
}

/// Install `fortunecookie:types/context@0.1.0` onto `linker` via the
/// wasmos resource-aware sync bridge (the `context` interface
/// declares the `ctx` resource).
pub fn install_context_via_wasmos<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    host: CtxHost,
) -> RuntimeResult<()> {
    sync_bridge_resource::install_host_call(
        engine,
        linker,
        component,
        CONTEXT_INTERFACE_NAME,
        Arc::new(host) as Arc<dyn SyncHostCall>,
    )
}

/// Convenience: install every wasmos-side host at once. Kept for
/// callers whose bindgen! world has already excluded all four
/// interfaces (Slice 4c-and-later state). Individual helpers above
/// are the right choice while the migration is partial.
pub fn install_all_wasmos_hosts<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    grants: GrantsHost,
    registry: RegistryHost,
    signatures: SignaturesHost,
    context: CtxHost,
) -> RuntimeResult<()> {
    install_grants_via_wasmos(engine, linker, component, grants)?;
    install_registry_via_wasmos(engine, linker, component, registry)?;
    install_signatures_via_wasmos(engine, linker, component, signatures)?;
    install_context_via_wasmos(engine, linker, component, context)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The install fns must compile against a caller-owned `Linker<S>`
    /// for any `S: Send + 'static`. This uses `()` as the smallest
    /// possible Store data type; the real executor's Store data is
    /// `WasmtimeHost`, and the fns are generic over both.
    #[test]
    fn install_helpers_are_generic_over_store_data() {
        fn _accepts<S: Send + 'static>(
            engine: &wasmtime::Engine,
            linker: &mut Linker<S>,
            component: &Component,
        ) -> RuntimeResult<()> {
            install_all_wasmos_hosts(
                engine,
                linker,
                component,
                GrantsHost::empty(),
                RegistryHost::new(Arc::new(
                    fc_broker_registry::BrokerRegistry::new(),
                )),
                SignaturesHost::new(
                    fc_signature::SignatureTable {
                        entries: Vec::new(),
                        payload: Vec::new(),
                        body_protected_bytes: Vec::new(),
                    },
                    Default::default(),
                    Default::default(),
                    Vec::new(),
                ),
                CtxHost::new([0u8; 32], Vec::new(), 0, std::collections::BTreeMap::new()),
            )
        }
        // Nothing to run — the compile-time check is the payload.
        let _ = _accepts::<()>;
    }
}
