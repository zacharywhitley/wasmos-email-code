//! The top-level [`Runtime`] trait — the primary abstraction consumers
//! program against (ADR §7).

use async_trait::async_trait;

use crate::component::{CompiledComponent, CompiledModule, ComponentSource};
use crate::config::CompileOptions;
use crate::context::ExecutionContext;
use crate::error::RuntimeResult;
use crate::metadata::RuntimeMetadata;

/// The wasmos runtime. One instance per adapter build; consumers
/// hold it behind an `Arc` and share it across tasks.
///
/// ## Async
///
/// The trait is `async` because ADR §18 makes async a first-class
/// concept. Sync-only runtimes (WAMR core-Wasm, dev-only) can
/// implement the async methods with synchronous bodies wrapped in
/// `async` — the trait doesn't require the implementation to await
/// anything.
///
/// ## Send + Sync
///
/// `Send + Sync + 'static` is required because every real consumer
/// holds this in an `Arc` and spawns work across tokio tasks (girder
/// actor loops, wasmos control-plane, ducklink extension threads).
#[async_trait]
pub trait Runtime: Send + Sync + 'static {
    /// Runtime identity + capabilities. Cheap (no allocation, no
    /// I/O); consumers may call frequently.
    fn metadata(&self) -> &RuntimeMetadata;

    /// Compile a Wasm component from source bytes/path/precompiled.
    ///
    /// Returns an opaque [`CompiledComponent`] handle. Adapters
    /// implement whatever caching + serialisation they support behind
    /// [`CompileOptions::cache_hint`]; the API does not expose the
    /// specific cache mechanism.
    async fn compile_component(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent>;

    /// Compile a core-Wasm module. Adapters that do not implement
    /// core-Wasm return [`crate::RuntimeError::CapabilityUnavailable`]
    /// with the missing capability.
    async fn compile_module(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledModule>;

    /// Instantiate a compiled component under the given execution
    /// context. Returns an opaque [`Instance`] handle.
    ///
    /// The [`ExecutionContext`]'s `wasi` field controls which WASI
    /// imports are wired into the guest's linker. `None` = no WASI;
    /// `Some(_)` = the described WASI environment.
    async fn instantiate(
        &self,
        component: &CompiledComponent,
        context: ExecutionContext,
    ) -> RuntimeResult<Instance>;

    // TODO(phase-3, workload=ducklink): add `register_host_interface`
    //   — the ADR §9 note that the abstraction should expose "an
    //   import registration mechanism", NOT a `linker()` getter.
    //   Discover the right shape by running a component through.
    // TODO(phase-3, workload=ducklink): add `precompile_to_cache` for
    //   the `engine.precompile_component` path.
}

/// Opaque per-instantiation instance handle. Owns the runtime's
/// backing store, resource table, WASI context, and instance data.
///
/// The API surface below is grown per-workload — each new
/// `call_<world>` method lands only when a workload actually needs
/// it (ADR §7: derive from real workloads, don't speculate).
pub struct Instance {
    inner: Box<dyn InstanceImpl>,
}

impl Instance {
    /// **Adapter-facing.** Wrap an adapter's implementation into the
    /// opaque handle. Consumers never call this directly.
    pub fn from_impl(inner: Box<dyn InstanceImpl>) -> Self {
        Self { inner }
    }

    /// Human-readable name (from the [`CompiledComponent`] that was
    /// instantiated). For diagnostics only.
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    /// Call the `wasi:cli/run/run` export of a wasip2 Command
    /// component.
    ///
    /// This is the wasip2 Command world's single entry point — a
    /// component that implements the Command world exports exactly
    /// one function taking no arguments and returning
    /// `result<_, _>` (Wasm-side); Ok is `Ok(())`, guest-signalled
    /// failure is `Err(())`.
    ///
    /// Adapters return [`crate::RuntimeError::MissingImport`] if the
    /// instantiated component does not expose the Command world.
    pub async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
        self.inner.call_wasi_command().await
    }
}

impl std::fmt::Debug for Instance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instance").field("name", &self.name()).finish_non_exhaustive()
    }
}

/// Adapter-facing trait — implemented by each adapter for its
/// per-instantiation handle. Not consumer-visible; consumers only see
/// the opaque [`Instance`] wrapper.
///
/// Method surface grows per-workload. Phase 2b lands
/// [`Self::call_wasi_command`] to satisfy the hello-world workload.
/// Additional methods (typed export invocation, guest-facing resource
/// creation, cancellation, streaming) land as workloads justify.
#[async_trait]
pub trait InstanceImpl: Send + 'static {
    /// Human-readable name from the [`CompiledComponent`] this
    /// instance was made from.
    fn name(&self) -> &str;

    /// Call the wasip2 `wasi:cli/run/run` export. See
    /// [`Instance::call_wasi_command`].
    async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>>;
}
