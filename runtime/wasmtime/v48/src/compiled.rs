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
pub(crate) struct WasmtimeCompiledComponent {
    /// The wasmtime component. Public within the crate so
    /// [`crate::runtime`] can reach in for `instantiate`.
    // TODO(phase-1b, workload=hello-world): consumed once instantiate()
    // grows a real body. Present now so Component::from_binary /
    // deserialize actually stores its output — the field goes live
    // the moment Phase 1b lands.
    #[allow(dead_code)]
    pub(crate) inner: wasmtime::component::Component,
    /// Human-readable name from the source
    /// [`wasmos_runtime_api::ComponentSource`]. Rendered in
    /// diagnostics.
    pub(crate) name: String,
    /// Engine ref kept for imports/exports introspection — Phase 6.1
    /// (component-metadata surface). `Component::component_type()
    /// .imports(engine)` requires the Engine to resolve type
    /// descriptors; wasmtime's Engine is `Arc<Inner>` internally so
    /// the clone stored here is a refcount bump, not a real copy.
    pub(crate) engine: wasmtime::Engine,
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
pub(crate) struct WasmtimeCompiledModule {
    /// The wasmtime module.
    // TODO(phase-1b, workload=tvm-wasm): consumed once instantiate()
    // grows a core-module path. Same rationale as
    // WasmtimeCompiledComponent.inner above.
    #[allow(dead_code)]
    pub(crate) inner: wasmtime::Module,
    /// Human-readable name from the source.
    pub(crate) name: String,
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
