//! ADR-014 Phase 5 provider wrapper — `WamrPortableRuntime`.
//!
//! Mirrors `hosts/wasmtime-core/src/lib.rs::WasmtimeCoreRuntime`. Wraps
//! `Runtime<WamrEngine>` behind the `ComponentRuntime` trait so the
//! provider-selection layer (`wasmcm-selector`) can route to it under
//! the `"wamr-portable"` provider identity.
//!
//! Extracted mechanically from the crate root by the sibling-split
//! refactor.

use crate::WamrEngine;

/// The ADR-014 `wamr-portable` provider — WasmCM's portable CM
/// implementation composed over WAMR treated as a Core Wasm engine.
///
/// Owns the [`WamrEngine`] `HostEngine` impl this crate defines plus a
/// [`wasmcm_runtime::Runtime`] driving portable Component Model
/// semantics. The trait surface for consumers is
/// [`wasmcm_runtime_api::ComponentRuntime`]; the raw portable
/// [`wasmcm_runtime::Runtime`] (which owns the [`WamrEngine`]) remains
/// reachable via [`Self::portable_runtime`] and
/// [`Self::portable_runtime_mut`] for callers that need to poke the
/// dispatcher pool / capability bit directly.
pub struct WamrPortableRuntime {
    runtime: wasmcm_runtime::Runtime<WamrEngine>,
}

impl WamrPortableRuntime {
    /// Construct a fresh provider wrapping a fresh [`WamrEngine`].
    ///
    /// Construction is infallible on purpose — [`WamrEngine::new`]
    /// itself is infallible (see its doc-block for the process-global
    /// runtime lazy-init story). The `Result` shape matches
    /// `wasmcm_host_wasmtime_core::WasmtimeCoreRuntime::new` so
    /// `wasmcm-selector`'s dispatcher can call both through the same
    /// `.ok().map(...)` shape without arm-specific glue.
    ///
    /// # Errors
    ///
    /// Currently infallible; returns `Result` for symmetry with the
    /// sibling providers and forward-compat with WAMR-side setup
    /// failures that a future landing might surface.
    #[allow(clippy::result_unit_err)]
    pub fn new() -> Result<Self, ()> {
        let engine = WamrEngine::new();
        Ok(Self {
            runtime: wasmcm_runtime::Runtime::new(engine),
        })
    }

    /// Borrow the wrapped portable [`Runtime`][wasmcm_runtime::Runtime]
    /// so consumers that already program against its narrow surface
    /// (rather than the still-stubbed `ComponentRuntime` trait) can
    /// reach it without going through the provider wrapper.
    #[must_use]
    pub fn portable_runtime(&self) -> &wasmcm_runtime::Runtime<WamrEngine> {
        &self.runtime
    }

    /// Borrow the wrapped portable [`Runtime`][wasmcm_runtime::Runtime]
    /// mutably.
    pub fn portable_runtime_mut(&mut self) -> &mut wasmcm_runtime::Runtime<WamrEngine> {
        &mut self.runtime
    }
}

impl wasmcm_runtime_api::ComponentRuntime for WamrPortableRuntime {
    type ComponentHandle = wasmcm_runtime::provider::RuntimeComponentHandle;
    type InstanceHandle = wasmcm_runtime::provider::RuntimeInstanceHandle;
    type FuncHandle = wasmcm_runtime::provider::RuntimeFuncHandle;
    type Error = wasmcm_runtime::RuntimeError;

    fn describe(&self) -> wasmcm_runtime_api::ProviderInfo {
        // Provider identity overrides the wrapped Runtime<E>'s
        // "wasmcm-portable" — this crate is a distinct provider
        // ("wamr-portable") in the ADR-014 selection registry.
        wasmcm_runtime_api::ProviderInfo {
            name: "wamr-portable",
            kind: wasmcm_runtime_api::ProviderKind::Portable,
            core_runtime: Some("wamr"),
            wit_version: wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION,
        }
    }

    fn compile(&self, bytes: &[u8]) -> Result<Self::ComponentHandle, Self::Error> {
        wasmcm_runtime_api::ComponentRuntime::compile(&self.runtime, bytes)
    }

    fn instantiate(
        &mut self,
        component: &Self::ComponentHandle,
        imports: &wasmcm_runtime_api::ImportBag,
    ) -> Result<Self::InstanceHandle, Self::Error> {
        wasmcm_runtime_api::ComponentRuntime::instantiate(
            &mut self.runtime,
            component,
            imports,
        )
    }

    fn get_export(
        &self,
        instance: &Self::InstanceHandle,
        name: &str,
    ) -> Result<Self::FuncHandle, Self::Error> {
        wasmcm_runtime_api::ComponentRuntime::get_export(&self.runtime, instance, name)
    }

    fn call(
        &mut self,
        f: &Self::FuncHandle,
        args: &[wasmcm_runtime_api::ComponentValue],
    ) -> Result<Vec<wasmcm_runtime_api::ComponentValue>, Self::Error> {
        wasmcm_runtime_api::ComponentRuntime::call(&mut self.runtime, f, args)
    }
}

#[cfg(test)]
mod portable_runtime_tests {
    use super::WamrPortableRuntime;
    use wasmcm_runtime_api::{ComponentRuntime, ProviderKind, COMPONENT_RUNTIME_WIT_VERSION};

    // Compile-time guard: WamrPortableRuntime satisfies ComponentRuntime.
    #[allow(dead_code)]
    fn _assert_impls_component_runtime() {
        fn requires_component_runtime<T: ComponentRuntime>() {}
        requires_component_runtime::<WamrPortableRuntime>();
    }

    #[test]
    fn describe_returns_wamr_portable_provider_info() {
        let rt = WamrPortableRuntime::new().expect("provider setup infallible");
        let info = rt.describe();
        assert_eq!(info.name, "wamr-portable");
        assert_eq!(info.kind, ProviderKind::Portable);
        assert_eq!(info.core_runtime, Some("wamr"));
        assert_eq!(info.wit_version, COMPONENT_RUNTIME_WIT_VERSION);
    }
}
