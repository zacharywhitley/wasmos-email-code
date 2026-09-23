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
//! # Slice ordering (as executed 2026-09-23)
//!
//! - **Slice 4a** (`6896cae9`, `fe21fcf7`) — helpers compiled as
//!   parallel infrastructure and split into per-interface fns.
//! - **Slice 4b** (`6dc7860c` → `ba26c1b4` → `3ff0d0d9`) — bindgen!
//!   world switched to `verifier-runtime-lite`, retired the
//!   `impl wit_registry::Host` and `impl wit_signatures::Host`
//!   blocks + unused helpers, retired the corresponding WasmtimeHost
//!   fields. Registry + signatures route through
//!   [`install_registry_via_wasmos`] +
//!   [`install_signatures_via_wasmos`].
//! - **Slice 4d** (`5e50f3fb`, `d1a9c09c`) — grants also routes
//!   through [`install_grants_via_wasmos`]. Enabled by refactoring
//!   fc-runtime-host's `Constraint` variant to use single-field
//!   tuple wrappers (`Case((K, V))`) which lift as
//!   `Value::Variant { payload: Some(Value::Tuple([...])) }` and
//!   pass the WIT canonical-ABI check. bindgen `wit_grants::Host`
//!   kept as an `unreachable!()` stub because the authorizer
//!   export's WIT `use grants.{...}` transitively requires the
//!   trait; `linker.allow_shadowing(true)` lets the wasmos install
//!   override at runtime.
//! - **Slice 4c** (`7026a71f`) — [`install_context_via_wasmos`]
//!   compiled and dry-run tested, but ctx methods DO NOT route
//!   through the wasmos handler because wasmtime tracks
//!   resource-method dispatch by ResourceType identity: bindgen
//!   registers ctx methods under `ResourceType::host::<Ctx>()`
//!   while `sync_bridge_resource` registers under
//!   `ResourceType::host_dynamic(disc)`. `allow_shadowing(true)`
//!   doesn't chain across different ResourceTypes. Retiring the
//!   bindgen HostCtx path needs either (A) a `sync_bridge_resource`
//!   extension that accepts a caller-provided ResourceType, or
//!   (B) refactoring the guest-export invocation to raw
//!   `Instance::get_typed_func` so `Resource<Ctx>` leaves the
//!   surface entirely. Both are follow-on arcs.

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
