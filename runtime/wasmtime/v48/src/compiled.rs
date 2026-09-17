//! Wasmtime-backed implementation of
//! [`wasmos_runtime_api::CompiledComponentImpl`] +
//! [`wasmos_runtime_api::CompiledModuleImpl`].
//!
//! These types carry the actual `wasmtime::component::Component` /
//! `wasmtime::Module` handles internally. They implement
//! `Send + Sync + 'static` because wasmtime's own `Component`/`Module`
//! types do — the wasmtime engine's `Arc<Inner>` shape makes this
//! trivial.

use std::any::Any;

use wasmos_runtime_api::component::{CompiledComponentImpl, CompiledModuleImpl};
use wasmos_runtime_api::{RuntimeError, RuntimeResult};

/// LTS-adapter concrete backing for
/// [`wasmos_runtime_api::CompiledComponent`]. Owns the underlying
/// `wasmtime::component::Component`.
///
/// **Not exported.** Consumers only ever see the opaque
/// [`wasmos_runtime_api::CompiledComponent`] handle; this type is
/// wrapped in `Arc<dyn CompiledComponentImpl>` before it leaves the
/// crate.
pub struct WasmtimeCompiledComponent {
    /// The wasmtime component. Public since Phase 6.15b — the
    /// ADR §8 downcast seam for consumers that need the raw
    /// wasmtime handle.
    pub inner: wasmtime::component::Component,
    /// Human-readable name from the source
    /// [`wasmos_runtime_api::ComponentSource`]. Rendered in
    /// diagnostics.
    pub name: String,
    /// Engine ref kept for imports/exports introspection — Phase 6.1
    /// (component-metadata surface). `Component::component_type()
    /// .imports(engine)` requires the Engine to resolve type
    /// descriptors; wasmtime's Engine is `Arc<Inner>` internally so
    /// the clone stored here is a refcount bump, not a real copy.
    pub engine: wasmtime::Engine,
}

impl CompiledComponentImpl for WasmtimeCompiledComponent {
    fn name(&self) -> &str {
        &self.name
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn imported_instance_names(&self) -> Vec<String> {
        // Phase 6.1 — enumerate the component's imported instance
        // names for the datalink-contract-style contract-major guard
        // pattern. Discards the ComponentItem type payload; callers
        // that want type detail can request a richer method later.
        self.inner
            .component_type()
            .imports(&self.engine)
            .map(|(name, _)| name.to_string())
            .collect()
    }
}

/// LTS-adapter concrete backing for
/// [`wasmos_runtime_api::CompiledModule`]. Owns the underlying
/// `wasmtime::Module` (core-Wasm path — used by tvm-wasm + girder
/// SIR + wasmos test harnesses per the Phase 0 inventory).
///
/// **Made `pub` at Phase 6.15b (2026-09-16)** — the ADR §8
/// downcast seam. Consumers that need the raw wasmtime handle
/// (e.g. Fiji's `openjdk-core::artifacts.rs` bridging cache
/// output back into wasmtime instantiation paths) reach it via
/// `compiled.as_any().downcast_ref::<WasmtimeCompiledModule>()
/// .map(|w| &w.inner)`.
pub struct WasmtimeCompiledModule {
    /// The wasmtime module.
    pub inner: wasmtime::Module,
    /// Human-readable name from the source.
    pub name: String,
    /// Raw wasm bytes preserved from the compile-time source.
    /// Populated only when the module contains a `dylink.0`
    /// custom section (wasi-sdk PIC output) — [`crate::dylink`]
    /// needs the raw bytes to plan a
    /// [`crate::runtime::WasmtimeV48Runtime::instantiate_dylink_pair`]
    /// call. `None` for plain non-PIC modules keeps the memory
    /// overhead of the common case at zero.
    ///
    /// `Arc<[u8]>` so a cloned `WasmtimeCompiledModule` handle
    /// (via `Arc<dyn CompiledModuleImpl>`) doesn't duplicate the
    /// underlying byte buffer.
    pub raw_bytes: Option<std::sync::Arc<[u8]>>,
}

impl CompiledModuleImpl for WasmtimeCompiledModule {
    fn name(&self) -> &str {
        &self.name
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn serialize(&self) -> RuntimeResult<Vec<u8>> {
        self.inner
            .serialize()
            .map_err(|e| RuntimeError::msg(format!("wasmtime Module::serialize: {e}")))
    }
}
