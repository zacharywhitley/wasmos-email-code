//! `wasmcm-host-wasmtime-core` — the ADR-014 **portable** Wasmtime
//! provider.
//!
//! # Position in the ADR-014 taxonomy
//!
//! ```text
//!                             Application
//!                                 |
//!                            WasmCM API
//!                                 |
//!                          ComponentRuntime  (wasmcm-runtime-api)
//!                                 |
//!                 +---------------+----------------+
//!                 |                                |
//!                 v                                v
//!         Native providers                  Portable providers
//!         (hosts/rust-cm — wasmtime-native)   |
//!                                             v
//!                                       Runtime<E: HostEngine>
//!                                       (crates/wasmcm-runtime)
//!                                             |
//!                                             v
//!                                     trait HostEngine
//!                                     (crates/wasmcm-host-api)
//!                                             |
//!                              +--------------+--------------+
//!                              |              |              |
//!                              v              v              v
//!                       WasmtimeCoreEngine   WAMR         Chicory  ...
//!                       (adapters/wasmtime-core)
//!                              ^
//!                              |
//!                        THIS CRATE composes:
//!                          hosts/wasmtime-core (this crate) ==
//!                            HostedLinker  (raw-core substrate for the
//!                                           runtime-guest, hosts/rust)
//!                          + Runtime<WasmtimeCoreEngine>
//!                          + `impl ComponentRuntime`
//! ```
//!
//! Wasmtime is treated as a Core-only engine. WasmCM owns Component
//! Model semantics. Internal exports of `wasmcm_runtime_guest.wasm`
//! (notably `wasmcm_dispatch_host_func`) are ordinary Core exports
//! here, reachable through vanilla `wasmtime::Instance::get_func` /
//! `get_export` calls — see the `dispatch_export` integration test for
//! the empirical demonstration that closes wasmtime issue #13976.
//!
//! # Phase-3 status
//!
//! - `describe()` returns the real `wasmtime-core` [`ProviderInfo`].
//! - `compile` / `instantiate` / `get_export` / `call` are wired-but-
//!   stubbed on the trait exactly as [`wasmcm_runtime::Runtime`]'s own
//!   Phase-2 `ComponentRuntime` impl in
//!   `crates/wasmcm-runtime/src/provider.rs`. Bodies grow in the
//!   phase that grows [`wasmcm_runtime_api::ComponentValue`] and
//!   [`wasmcm_runtime_api::ImportBag`] out of their Phase-1 placeholder
//!   shapes; until then the raw-core substrate remains reachable via
//!   [`WasmtimeCoreRuntime::hosted_linker_mut`] / [`instantiate_runtime_guest`].
//!
//! # Never-nest invariant
//!
//! This crate MUST NOT depend on wasmtime's `component-model` feature.
//! See the `Cargo.toml` comment.
//!
//! [`instantiate_runtime_guest`]: WasmtimeCoreRuntime::instantiate_runtime_guest

#![deny(unsafe_code)]

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_host_api::Error as HostEngineError;
use wasmcm_host::HostedLinker;
use wasmcm_runtime::{Runtime, RuntimeError};
use wasmcm_runtime_api::{
    ComponentRuntime, ComponentValue, ImportBag, ProviderInfo, ProviderKind,
    COMPONENT_RUNTIME_WIT_VERSION,
};
use wasmtime::{Engine, Instance};

/// The ADR-014 `wasmtime-core` provider — WasmCM's portable CM
/// implementation composed over wasmtime treated as a Core Wasm engine.
///
/// Owns two independent Wasmtime execution surfaces plus the portable
/// runtime that drives them:
///
/// 1. **Raw-core substrate ([`HostedLinker`])**. A `wasmtime::Engine`,
///    `wasmtime::Store<HostState>`, and `wasmtime::Linker<HostState>`
///    with the 47 `env.host_*` primitives from
///    [`wasmcm_host::install_primitives`] pre-installed. Used to
///    boot `wasmcm_runtime_guest.wasm` at the Core Wasm level. Because
///    no component boundary exists on this instance, internal exports
///    like `wasmcm_dispatch_host_func` are reachable through ordinary
///    `wasmtime::Instance::get_export` — see the crate-root note on
///    wasmtime #13976.
/// 2. **Portable-CM engine ([`Runtime<WasmtimeCoreEngine>`])**. The
///    same `Runtime<E>` all portable providers use, backed here by the
///    [`WasmtimeCoreEngine`] `HostEngine` impl from
///    `adapters/wasmtime-core`. This is the ADR-014 Portable-CM path
///    driven by the `ComponentRuntime` trait consumers program
///    against.
///
/// The two surfaces are deliberately independent: `HostedLinker` is
/// the raw-core validation lane (Rust-side analogue of
/// `hosts/js/`); `Runtime<WasmtimeCoreEngine>` is the portable-CM
/// driver adapters like `adapter-wasm-cm` compose against. Phase 3's
/// job is to bring them under one `ComponentRuntime` roof, not to
/// unify their state.
pub struct WasmtimeCoreRuntime {
    /// The raw-core substrate wasmtime `Engine` + `Store` + `Linker`
    /// bundled by [`HostedLinker`]. Kept as a public getter so tests
    /// and the runtime-guest bootstrap workflow have direct access to
    /// each field.
    hosted: HostedLinker,
    /// The portable-CM runtime driven by `WasmtimeCoreEngine`. This is
    /// the surface that carries the `ComponentRuntime` impl.
    runtime: Runtime<WasmtimeCoreEngine>,
}

impl WasmtimeCoreRuntime {
    /// Construct a fresh provider with both surfaces initialised.
    ///
    /// # Errors
    ///
    /// Returns [`WasmtimeCoreRuntimeError::Setup`] if either wasmtime
    /// setup fails (`HostedLinker::new` for the raw-core lane, or
    /// [`WasmtimeCoreEngine::new`] for the portable-CM lane).
    pub fn new() -> Result<Self, WasmtimeCoreRuntimeError> {
        let hosted = HostedLinker::new().map_err(|e| WasmtimeCoreRuntimeError::Setup {
            surface: "hosted-linker (raw-core substrate)",
            detail: e.to_string(),
        })?;
        let engine =
            WasmtimeCoreEngine::new().map_err(|e| WasmtimeCoreRuntimeError::Setup {
                surface: "wasmtime-core HostEngine",
                detail: e.to_string(),
            })?;
        let runtime = Runtime::new(engine);
        Ok(Self { hosted, runtime })
    }

    /// Borrow the underlying [`HostedLinker`] immutably.
    ///
    /// Callers that just need to inspect the wasmtime `Engine`
    /// (e.g. to compile ancillary modules against the same engine
    /// used to link the runtime-guest) use this. For mutating work
    /// — instantiating modules, updating the store, defining fresh
    /// linker imports — see [`Self::hosted_linker_mut`].
    #[must_use]
    pub fn hosted_linker(&self) -> &HostedLinker {
        &self.hosted
    }

    /// Borrow the underlying [`HostedLinker`] mutably.
    ///
    /// This is the raw-core escape hatch used by (a) the Phase-3
    /// integration test that reaches for `wasmcm_dispatch_host_func`
    /// on an instantiated runtime-guest, and (b) callers that need to
    /// boot the runtime-guest before the trait surface has grown to
    /// cover their use case. Escape hatches stay below the HAL per
    /// ADR-014 §Design principles.
    pub fn hosted_linker_mut(&mut self) -> &mut HostedLinker {
        &mut self.hosted
    }

    /// Convenience: compile + instantiate `wasmcm_runtime_guest.wasm`
    /// bytes onto the raw-core substrate, then hand back the wasmtime
    /// [`Instance`] for direct core-Wasm export inspection.
    ///
    /// Phase-3 headline demonstrator. Called by the integration test
    /// to reach for `wasmcm_dispatch_host_func` via
    /// [`Instance::get_func`].
    ///
    /// # Errors
    ///
    /// Surfaces any wasmtime compile/link/instantiate error from the
    /// raw-core substrate as [`WasmtimeCoreRuntimeError::RuntimeGuest`].
    pub fn instantiate_runtime_guest(
        &mut self,
        bytes: &[u8],
    ) -> Result<Instance, WasmtimeCoreRuntimeError> {
        self.hosted
            .instantiate_runtime_guest(bytes)
            .map_err(|e| WasmtimeCoreRuntimeError::RuntimeGuest(e.to_string()))
    }

    /// Borrow the underlying [`Runtime`] immutably — the portable-CM
    /// driver over [`WasmtimeCoreEngine`]. Consumers that already
    /// program against `Runtime`'s narrow-surface API (rather than the
    /// still-stubbed `ComponentRuntime` trait) reach in through here.
    #[must_use]
    pub fn portable_runtime(&self) -> &Runtime<WasmtimeCoreEngine> {
        &self.runtime
    }

    /// Borrow the underlying [`Runtime`] mutably.
    pub fn portable_runtime_mut(&mut self) -> &mut Runtime<WasmtimeCoreEngine> {
        &mut self.runtime
    }

    /// Borrow the raw-core wasmtime [`Engine`] used by the substrate.
    /// Provided for readers that only need engine handle equality
    /// without opening the whole `HostedLinker`.
    #[must_use]
    pub fn engine(&self) -> &Engine {
        &self.hosted.engine
    }
}

/// Placeholder Component-Model handles for the Phase-3 trait wiring.
///
/// The concrete types (component blob storage, instance identity,
/// export lookup) land alongside the trait-body work in the phase
/// that grows [`wasmcm_runtime_api::ComponentValue`] and
/// [`wasmcm_runtime_api::ImportBag`]. See the crate-root Phase-3
/// status note — this mirrors the Phase-2 placeholder shapes in
/// `crates/wasmcm-runtime/src/provider.rs`.
pub struct WasmtimeCoreComponentHandle {
    _phase3: (),
}

/// Placeholder for a Phase-3 instance projection.
pub struct WasmtimeCoreInstanceHandle {
    _phase3: (),
}

/// Placeholder for a Phase-3 export projection.
pub struct WasmtimeCoreFuncHandle {
    _phase3: (),
}

/// Failure enum for [`WasmtimeCoreRuntime`].
///
/// Kept narrow: setup surfaces at `new()`, runtime-guest surfaces at
/// [`WasmtimeCoreRuntime::instantiate_runtime_guest`], and everything
/// that flows through the `ComponentRuntime` trait surface is a
/// [`RuntimeError`] (already the portable runtime's error type).
#[derive(thiserror::Error, Debug)]
pub enum WasmtimeCoreRuntimeError {
    /// One of the wasmtime surfaces failed to initialise. `surface`
    /// names which one (`"hosted-linker (raw-core substrate)"` vs.
    /// `"wasmtime-core HostEngine"`).
    #[error("wasmtime-core provider setup failed on {surface}: {detail}")]
    Setup {
        /// Which surface's setup failed. See variants above.
        surface: &'static str,
        /// The wasmtime error string, preserved verbatim.
        detail: String,
    },

    /// Loading or instantiating `wasmcm_runtime_guest.wasm` on the
    /// raw-core substrate failed.
    #[error("wasmtime-core runtime-guest bootstrap failed: {0}")]
    RuntimeGuest(String),

    /// Portable-runtime surface returned an error. `ComponentRuntime`
    /// method impls wrap [`RuntimeError`] into this arm.
    #[error("wasmtime-core portable runtime: {0}")]
    Portable(#[from] RuntimeError),

    /// A raw-core HostEngine op reported an error. Reserved for the
    /// Phase-3 trait bodies that grow past the current stubs.
    #[error("wasmtime-core host-engine: {0}")]
    HostEngine(#[from] HostEngineError),
}

impl ComponentRuntime for WasmtimeCoreRuntime {
    type ComponentHandle = WasmtimeCoreComponentHandle;
    type InstanceHandle = WasmtimeCoreInstanceHandle;
    type FuncHandle = WasmtimeCoreFuncHandle;
    type Error = RuntimeError;

    fn describe(&self) -> ProviderInfo {
        ProviderInfo {
            name: "wasmtime-core",
            kind: ProviderKind::Portable,
            core_runtime: Some("wasmtime"),
            wit_version: COMPONENT_RUNTIME_WIT_VERSION,
        }
    }

    fn compile(&self, _bytes: &[u8]) -> Result<Self::ComponentHandle, Self::Error> {
        Err(RuntimeError::Unsupported(
            "ComponentRuntime::compile on wasmtime-core is a Phase-3 stub; \
             use `WasmtimeCoreRuntime::hosted_linker_mut()` for the raw-core \
             substrate or `portable_runtime_mut()` for the narrow-surface \
             Runtime<E> API until later phases grow ComponentValue / \
             ImportBag out of Phase-1 placeholder shapes"
                .into(),
        ))
    }

    fn instantiate(
        &mut self,
        _component: &Self::ComponentHandle,
        _imports: &ImportBag,
    ) -> Result<Self::InstanceHandle, Self::Error> {
        Err(RuntimeError::Unsupported(
            "ComponentRuntime::instantiate on wasmtime-core is a Phase-3 stub; \
             use `portable_runtime_mut().instantiate_with_imports(...)` in the \
             meantime"
                .into(),
        ))
    }

    fn get_export(
        &self,
        _instance: &Self::InstanceHandle,
        _name: &str,
    ) -> Result<Self::FuncHandle, Self::Error> {
        Err(RuntimeError::Unsupported(
            "ComponentRuntime::get_export on wasmtime-core is a Phase-3 stub; \
             use `RuntimeInstance` export accessors on the underlying portable \
             Runtime until the trait bodies land"
                .into(),
        ))
    }

    fn call(
        &mut self,
        _f: &Self::FuncHandle,
        _args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, Self::Error> {
        Err(RuntimeError::Unsupported(
            "ComponentRuntime::call on wasmtime-core is a Phase-3 stub; \
             use `Runtime::call_export` / `call_scalar_export` via \
             `portable_runtime_mut()` in the meantime"
                .into(),
        ))
    }
}

/// Version string — matches `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time guard: WasmtimeCoreRuntime satisfies
    // ComponentRuntime. Integration tests in `tests/` exercise the
    // real describe() call and (Phase-3 headline) the raw-core
    // `wasmcm_dispatch_host_func` export path.
    #[allow(dead_code)]
    fn _assert_impls_component_runtime() {
        fn requires_component_runtime<T: ComponentRuntime>() {}
        requires_component_runtime::<WasmtimeCoreRuntime>();
    }

    #[test]
    fn describe_returns_wasmtime_core_provider_info() {
        let rt = WasmtimeCoreRuntime::new().expect("provider setup");
        let info = rt.describe();
        assert_eq!(info.name, "wasmtime-core");
        assert_eq!(info.kind, ProviderKind::Portable);
        assert_eq!(info.core_runtime, Some("wasmtime"));
        assert_eq!(info.wit_version, COMPONENT_RUNTIME_WIT_VERSION);
    }
}
