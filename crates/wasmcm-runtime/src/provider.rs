//! ADR-014 Phase 2 — `ComponentRuntime` provider wiring.
//!
//! Implements [`wasmcm_runtime_api::ComponentRuntime`] for
//! [`crate::Runtime<E>`] so the portable runtime shows up under the
//! new provider taxonomy without any behavior change.
//!
//! # Phase-2 scope
//!
//! Trait wiring + [`describe`] only. The four operational methods
//! (`compile`, `instantiate`, `get_export`, `call`) grow in Phase 3
//! once [`wasmcm_runtime_api::ComponentValue`] and
//! [`wasmcm_runtime_api::ImportBag`] leave their Phase-1 placeholder
//! shapes. Until then those methods return
//! [`RuntimeError::Unsupported`] with a diagnostic pointing at the
//! narrow-surface path (`Runtime::instantiate_with_imports`,
//! `Runtime::call_export`) that existing callers already use.
//!
//! [`describe`]: wasmcm_runtime_api::ComponentRuntime::describe

use wasmcm_host_api::HostEngine;
use wasmcm_runtime_api::{
    ComponentRuntime, ComponentValue, ImportBag, ProviderInfo, ProviderKind,
    COMPONENT_RUNTIME_WIT_VERSION,
};

use alloc::vec::Vec;

use crate::{Runtime, RuntimeError};

/// Placeholder handles for the Phase-2 wiring.
///
/// The concrete handle types (component blob storage, instance
/// identity, export lookup) land in Phase 3 alongside the real
/// operational methods. Until then callers get a clean
/// `Unsupported` on the trait path and continue to use
/// `Runtime`'s existing narrow-surface API.
pub struct RuntimeComponentHandle {
    _phase2: (),
}

/// Placeholder handle for a Phase-3 instance projection.
pub struct RuntimeInstanceHandle {
    _phase2: (),
}

/// Placeholder handle for a Phase-3 export projection.
pub struct RuntimeFuncHandle {
    _phase2: (),
}

impl<E: HostEngine> ComponentRuntime for Runtime<E> {
    type ComponentHandle = RuntimeComponentHandle;
    type InstanceHandle = RuntimeInstanceHandle;
    type FuncHandle = RuntimeFuncHandle;
    type Error = RuntimeError;

    fn describe(&self) -> ProviderInfo {
        ProviderInfo {
            name: "wasmcm-portable",
            kind: ProviderKind::Portable,
            core_runtime: Some("host-engine"),
            wit_version: COMPONENT_RUNTIME_WIT_VERSION,
        }
    }

    fn compile(&self, _bytes: &[u8]) -> Result<Self::ComponentHandle, Self::Error> {
        Err(RuntimeError::Unsupported(alloc::format!(
            "ComponentRuntime::compile via Phase-2 wiring is a stub; \
             callers should keep using `wasmcm_parser::parse` + \
             `Runtime::instantiate_with_imports` until Phase 3 grows \
             ComponentValue and ImportBag out of their placeholder shapes"
        )))
    }

    fn instantiate(
        &mut self,
        _component: &Self::ComponentHandle,
        _imports: &ImportBag,
    ) -> Result<Self::InstanceHandle, Self::Error> {
        Err(RuntimeError::Unsupported(alloc::format!(
            "ComponentRuntime::instantiate via Phase-2 wiring is a stub; \
             use `Runtime::instantiate_with_imports` until Phase 3"
        )))
    }

    fn get_export(
        &self,
        _instance: &Self::InstanceHandle,
        _name: &str,
    ) -> Result<Self::FuncHandle, Self::Error> {
        Err(RuntimeError::Unsupported(alloc::format!(
            "ComponentRuntime::get_export via Phase-2 wiring is a stub; \
             use `RuntimeInstance` export accessors until Phase 3"
        )))
    }

    fn call(
        &mut self,
        _f: &Self::FuncHandle,
        _args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, Self::Error> {
        Err(RuntimeError::Unsupported(alloc::format!(
            "ComponentRuntime::call via Phase-2 wiring is a stub; \
             use `Runtime::call_export` / `call_scalar_export` until Phase 3"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time guard: `Runtime<E>` implements `ComponentRuntime`
    // for every valid `E: HostEngine`. Downstream integration tests
    // (see `adapters/mock`) exercise the concrete describe() call
    // once a Runtime is materialised.
    #[allow(dead_code)]
    fn _assert_runtime_impls_component_runtime<E: HostEngine>() {
        fn requires_component_runtime<T: ComponentRuntime>() {}
        requires_component_runtime::<Runtime<E>>();
    }
}
