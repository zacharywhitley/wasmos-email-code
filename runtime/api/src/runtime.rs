//! The top-level [`Runtime`] trait — the primary abstraction consumers
//! program against (ADR §7).
//!
//! **Skeleton only.** The exact method surface is Phase 1b work — the
//! ADR is explicit that "the final API should be derived from actual
//! wasmos workloads" (§7). This module defines the minimum surface
//! visible from the inventory synthesis; concrete method additions
//! land as Phase 1b runs representative workloads through and
//! discovers what's genuinely required.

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
///
/// ## Invocation surface
///
/// [`Instance`] is where the actual "call a guest export" methods
/// will live — but they need workload validation to shape correctly.
/// Phase 1a leaves `Instance` a placeholder opaque type; Phase 1b
/// runs a simple workload through and grows the method surface.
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
    /// with the missing capability. tvm-wasm + girder + wasmos test
    /// harnesses drive this path.
    ///
    /// TODO(phase-1b, workload=tvm-wasm): validate the shape against
    /// tvm-wasm's `TvmBuilder::build` path — the biggest core-Wasm
    /// consumer in the inventory.
    async fn compile_module(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledModule>;

    /// Instantiate a compiled component under the given execution
    /// context. Returns an opaque [`Instance`] handle.
    ///
    /// TODO(phase-1b, workload=hello-world): the specific
    /// [`Instance`] type + its invoke methods land at Phase 1b. Today
    /// this returns a placeholder.
    async fn instantiate(
        &self,
        component: &CompiledComponent,
        context: ExecutionContext,
    ) -> RuntimeResult<Instance>;

    // TODO(phase-1b, workload=hello-world): add `register_host_interface`
    //   — the ADR §9 note that the abstraction should expose "an
    //   import registration mechanism", NOT a `linker()` getter.
    //   Discover the right shape by running a component through.
    // TODO(phase-1b, workload=ducklink): add `precompile_to_cache` for
    //   the `engine.precompile_component` path — but only after
    //   ducklink's actual cache use is threaded through.
}

/// Opaque per-instantiation instance handle.
///
/// **Placeholder only.** Invocation methods (`call`, `call_async`,
/// `call_typed`, resource-passing, cancellation) land at Phase 1b
/// after a simple workload discovers the shape. `Send + 'static` is
/// asserted because every real consumer needs to `spawn` an actor
/// loop that owns one.
///
/// TODO(phase-1b, workload=hello-world): expand.
pub struct Instance {
    // TODO(phase-1b, workload=hello-world): opaque
    // `Arc<dyn InstanceImpl>` here, same pattern as CompiledComponent.
    // Left as `()` for now so the trait's return type is nameable.
    _placeholder: (),
}

impl Instance {
    /// **Adapter-facing.** Constructor. Consumers never call this
    /// directly; they receive `Instance` values from
    /// [`Runtime::instantiate`].
    ///
    /// TODO(phase-1b, workload=hello-world): change signature once
    /// `InstanceImpl` exists.
    pub fn placeholder() -> Self {
        Self { _placeholder: () }
    }
}

impl std::fmt::Debug for Instance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instance").finish_non_exhaustive()
    }
}
