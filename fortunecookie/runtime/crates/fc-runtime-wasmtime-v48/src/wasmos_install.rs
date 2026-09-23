//! ADR-0029 §Slice-4 — install the runtime-neutral FortuneCookie
//! sibling-package hosts (from `fc-runtime-host`) onto a
//! caller-owned `wasmtime::component::Linker`.
//!
//! Retiring the `wasmtime::component::bindgen!` invocation for the
//! four FortuneCookie sibling-package interfaces requires two moves:
//!
//! 1. Reduce (or replace) the bindgen! world so it stops generating
//!    Host traits for `fortunecookie:authorization/grants`,
//!    `fortunecookie:broker/registry`,
//!    `fortunecookie:evidence/signatures`, and
//!    `fortunecookie:types/context`.
//! 2. Install those interfaces onto the wasmtime linker via the
//!    wasmos-native path — the sync-bridge public entry points in
//!    [`wasmos_runtime_wasmtime_v48`].
//!
//! This module lands step 2 as parallel infrastructure. It is not
//! yet called from the executor's linker setup — installing it while
//! the bindgen! path also registers the same interfaces would trip
//! wasmtime's duplicate-registration guard. The switchover happens
//! interface-by-interface in a follow-on slice as the bindgen! world
//! reduces.
//!
//! # Usage (once bindgen! stops generating these interfaces)
//!
//! ```ignore
//! use fc_runtime_host::{CtxHost, GrantsHost, RegistryHost, SignaturesHost};
//! use fc_runtime_wasmtime_v48::wasmos_install::install_wasmos_hosts;
//!
//! // Executor's linker setup, once bindgen! no longer generates
//! // these interfaces:
//! install_wasmos_hosts(
//!     &engine,
//!     &mut linker,
//!     &component,
//!     GrantsHost::new(grants),
//!     RegistryHost::new(Arc::clone(&broker_registry)),
//!     SignaturesHost::new(sigs, verified, trusted, aad),
//!     CtxHost::new(cookie_id, delegation_chain, now, attributes),
//! )?;
//! ```

use std::sync::Arc;

use fc_runtime_host::{
    CtxHost, GrantsHost, RegistryHost, SignaturesHost, CONTEXT_INTERFACE_NAME,
    GRANTS_INTERFACE_NAME, REGISTRY_INTERFACE_NAME, SIGNATURES_INTERFACE_NAME,
};
use wasmos_runtime_api::{RuntimeResult, SyncHostCall};
use wasmos_runtime_wasmtime_v48::{sync_bridge, sync_bridge_resource};
use wasmtime::component::{Component, Linker};

/// Install every FortuneCookie sibling-package host onto `linker`.
///
/// - `grants`, `registry`, `signatures` route through the stateless
///   sync bridge — none of them declare a resource in the WIT
///   surface.
/// - `context` routes through the resource-aware sync bridge because
///   `fortunecookie:types/context@0.1.0` declares the `ctx` resource.
///
/// Wasmtime's duplicate-registration guard means callers MUST also
/// remove the bindgen!-generated `add_to_linker` call for the same
/// four interfaces before invoking this. Until that happens, this
/// helper is compiled-but-unused parallel infrastructure.
pub fn install_wasmos_hosts<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    grants: GrantsHost,
    registry: RegistryHost,
    signatures: SignaturesHost,
    context: CtxHost,
) -> RuntimeResult<()> {
    // Stateless three first — grants / registry / signatures. Each
    // is an `Arc<dyn SyncHostCall>` and lands via the stateless
    // bridge. Interfaces that are absent from the component's
    // imports are no-ops (documented on
    // `sync_bridge::install_stateless_host_call`).
    sync_bridge::install_stateless_host_call(
        engine,
        linker,
        component,
        GRANTS_INTERFACE_NAME,
        Arc::new(grants) as Arc<dyn SyncHostCall>,
    )?;
    sync_bridge::install_stateless_host_call(
        engine,
        linker,
        component,
        REGISTRY_INTERFACE_NAME,
        Arc::new(registry) as Arc<dyn SyncHostCall>,
    )?;
    sync_bridge::install_stateless_host_call(
        engine,
        linker,
        component,
        SIGNATURES_INTERFACE_NAME,
        Arc::new(signatures) as Arc<dyn SyncHostCall>,
    )?;
    // Resource-aware: `context` declares the `ctx` resource.
    sync_bridge_resource::install_host_call(
        engine,
        linker,
        component,
        CONTEXT_INTERFACE_NAME,
        Arc::new(context) as Arc<dyn SyncHostCall>,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The install fn must compile against a caller-owned `Linker<S>`
    /// for any `S: Send + 'static`. This uses `()` as the smallest
    /// possible Store data type; the real executor's Store data is
    /// `WasmtimeHost`, and the fn is generic over both.
    #[test]
    fn install_wasmos_hosts_is_generic_over_store_data() {
        fn _accepts<S: Send + 'static>(
            engine: &wasmtime::Engine,
            linker: &mut Linker<S>,
            component: &Component,
        ) -> RuntimeResult<()> {
            install_wasmos_hosts(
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
