//! Resource-body storage rows held inside the [`crate::WamrEngine`]'s
//! six generation-checked [`wasmcm_host_api::HandleTable`]s.
//!
//! Under ADR-014 these are no longer wit-bindgen `Resource<T>` wrappers
//! — they are the concrete WAMR-side data the [`wasmcm_host_api::Handle`]
//! slots point at. The kind tags (Module / Instance / Func / Memory /
//! Table / Global) live in `wasmcm-host-api`; the values below are the
//! per-kind bodies WAMR needs.
//!
//! The WAMR-side handle types (`WamrModule`, `WamrInstance`, …) are
//! feature-gated on `wamr`. Under the default (no-feature) build they
//! degrade to unit structs so the [`crate::WamrEngine`] impl in `lib.rs`
//! can still typecheck and return `Error::UnsupportedFeature`. Under
//! `--features wamr` they wrap `wamr-rust-sdk` handles.
//!
//! ## The `GlobalRuntime` singleton
//!
//! WAMR's `wasm_runtime_init` / `wasm_runtime_destroy` are process-
//! global — only ONE runtime per process. Every `WamrModule` /
//! `WamrInstance` created here references the same `OnceLock`-held
//! `Runtime`. This matches `wasmos/crates/host-wamr` line 44-48 and
//! is the reason we can safely `'static`-launder module handles into
//! the resource table: the runtime cannot be dropped while any handle
//! is live.

#[cfg(feature = "wamr")]
use std::sync::OnceLock;

// -----------------------------------------------------------------------------
// GlobalRuntime singleton (feature = "wamr" only)
// -----------------------------------------------------------------------------

/// Newtype wrapping WAMR's `Runtime` with unsafe `Send + Sync` for
/// storage in a process-global `OnceLock`. Safety follows from WAMR's
/// internal locking when built with thread-mgr (the SDK's default).
#[cfg(feature = "wamr")]
pub(crate) struct GlobalRuntime(pub(crate) wamr_rust_sdk::runtime::Runtime);
#[cfg(feature = "wamr")]
// SAFETY: WAMR synchronizes internally when built with thread-mgr /
// pthread support; the SDK's default build enables both. Cross-thread
// use of the Runtime handle only ever calls in with a stable pointer.
unsafe impl Sync for GlobalRuntime {}
#[cfg(feature = "wamr")]
// SAFETY: same reasoning as `Sync` above.
unsafe impl Send for GlobalRuntime {}

#[cfg(feature = "wamr")]
static GLOBAL_RUNTIME: OnceLock<GlobalRuntime> = OnceLock::new();

/// Return a reference to the process-global WAMR runtime, creating it
/// on first call. Every consumer in this crate goes through this path
/// — no direct `Runtime::new()` calls.
///
/// # Errors
///
/// Returns a formatted string describing the underlying WAMR init
/// failure. Callers typically map this into `Error::Compile`.
#[cfg(feature = "wamr")]
pub(crate) fn wamr_runtime() -> Result<&'static wamr_rust_sdk::runtime::Runtime, String> {
    if let Some(gr) = GLOBAL_RUNTIME.get() {
        return Ok(&gr.0);
    }
    let rt = wamr_rust_sdk::runtime::Runtime::new().map_err(|e| format!("{e:?}"))?;
    // Race-tolerant: two threads calling this concurrently — the second
    // insert loses; both threads still return the winner.
    let _ = GLOBAL_RUNTIME.set(GlobalRuntime(rt));
    // SAFETY: OnceLock::get() after a successful set() cannot return
    // None; unwrap is provably safe.
    Ok(&GLOBAL_RUNTIME.get().unwrap().0)
}

/// Idempotently init WAMR's per-thread env. tokio's multi-thread
/// scheduler moves async tasks between worker threads at yield points,
/// so every OS thread that reaches into the SDK must call this first.
/// WAMR guards double-init internally.
#[cfg(feature = "wamr")]
pub(crate) fn ensure_thread_env() {
    // SAFETY: `wasm_runtime_init_thread_env` is idempotent and takes no
    // arguments. Called from any thread that is about to reach into
    // WAMR SDK state — Module::from_vec, Instance::new, Function::call.
    unsafe {
        let _ = wamr_sys::wasm_runtime_init_thread_env();
    }
}

// -----------------------------------------------------------------------------
// Resource bodies — one row-type per HandleKind.
// -----------------------------------------------------------------------------

/// Compiled core-Wasm module. Feature-gated: real `Module` under
/// `wamr`; opaque marker under default.
#[cfg(feature = "wamr")]
pub struct WamrModule {
    pub(crate) inner: wamr_rust_sdk::module::Module,
}
#[cfg(feature = "wamr")]
// SAFETY: WAMR internally synchronizes Module access under thread-mgr.
unsafe impl Send for WamrModule {}
#[cfg(feature = "wamr")]
// SAFETY: same reasoning as `Send`.
unsafe impl Sync for WamrModule {}

/// Default-build placeholder — the crate compiles without pulling in
/// WAMR C sources, but every operation returns `Error::UnsupportedFeature`.
#[cfg(not(feature = "wamr"))]
pub struct WamrModule {
    _private: (),
}

/// Instantiated core-Wasm module. Feature-gated as above.
#[cfg(feature = "wamr")]
pub struct WamrInstance {
    pub(crate) inner: wamr_rust_sdk::instance::Instance,
}
#[cfg(feature = "wamr")]
// SAFETY: WAMR internally synchronizes Instance access.
unsafe impl Send for WamrInstance {}
#[cfg(feature = "wamr")]
// SAFETY: same reasoning as `Send`.
unsafe impl Sync for WamrInstance {}

/// Default-build placeholder — see [`WamrModule`].
#[cfg(not(feature = "wamr"))]
pub struct WamrInstance {
    _private: (),
}

/// Function reference stored in the [`crate::WamrEngine`]'s `funcs`
/// handle table.
///
/// Two arms today, matching the two ways a [`wasmcm_host_api::FuncHandle`]
/// can come to be:
///
/// - [`WamrFunctionRef::Sdk`] — a `Function` looked up from an
///   instantiated module via
///   [`wasmcm_host_api::HostEngine::instance_export_func`]. Backed by
///   `wamr-rust-sdk`.
/// - [`WamrFunctionRef::Callback`] — a synthesized func minted by
///   [`wasmcm_host_api::HostEngine::create_host_func`] (or its `_ext` /
///   `_async` variants). Not backed by WAMR at all — the invocation
///   goes through the engine's [`crate::dispatcher::CallbackTable`] by
///   `slot`.
///
/// Under the default (no-`wamr`) build only the `Callback` arm exists —
/// the SDK-backed variant would need `wamr-rust-sdk` types.
#[cfg(feature = "wamr")]
pub enum WamrFunctionRef {
    /// SDK-owned `Function` + parent-instance handle.  In v1.0.0
    /// neither `Instance` nor `Function` implements `Clone`, so:
    /// * the `Function` is wrapped in `Arc` so `HostEngine::call` can
    ///   share it across a lookup-and-invoke split without a real
    ///   clone,
    /// * the parent instance is stored as an engine-side
    ///   [`wasmcm_host_api::InstanceHandle`] and re-borrowed from the
    ///   engine's `instances` HandleTable at call time.
    Sdk {
        /// Handle to the parent instance stored in the engine's
        /// `instances` HandleTable.  `HostEngine::call` looks it up
        /// on demand to satisfy `Function::call(&self, &Instance, ...)`.
        parent_instance: wasmcm_host_api::InstanceHandle,
        /// The exported function handle from `wamr-rust-sdk`, wrapped
        /// in `Arc` so `call` can hold a clone across the
        /// snapshot-then-dispatch split without requiring `Function:
        /// Clone` (which the pinned v1.0.0 SDK does not provide).
        func: std::sync::Arc<wamr_rust_sdk::function::Function>,
    },
    /// A callback-backed synthesized func. `slot` is the index into the
    /// engine's [`crate::dispatcher::DispatcherPool`] + matching
    /// [`crate::dispatcher::CallbackTable`] slot.
    Callback {
        /// Slot index in `[0, POOL_SIZE)`.
        slot: u32,
    },
}
#[cfg(feature = "wamr")]
// SAFETY: WAMR internally synchronizes Function invocation; the
// callback arm is a plain `u32`.
unsafe impl Send for WamrFunctionRef {}
#[cfg(feature = "wamr")]
// SAFETY: same reasoning as `Send`.
unsafe impl Sync for WamrFunctionRef {}

/// Default-build placeholder — see [`WamrModule`]. Under the default
/// build only the callback-backed arm is reachable (no SDK types are
/// linked in).
#[cfg(not(feature = "wamr"))]
pub enum WamrFunctionRef {
    /// A callback-backed synthesized func. Same shape as the
    /// feature-gated variant.
    Callback {
        /// Slot index in `[0, POOL_SIZE)`.
        slot: u32,
    },
}

/// Exported memory reference. Not backed by a `wamr-rust-sdk` type
/// today — the SDK has no `Memory` wrapper (ADR-013 Blocker 1). Under
/// `wamr` this record carries the raw WAMR C-level module-instance
/// pointer needed to service memory ops via `ffi::` helpers.
///
/// The parent [`WamrInstance`] sits in the same handle table and MUST
/// outlive the memory ref; releasing the parent instance handle turns
/// the raw pointer stale. Callers obtain memory handles via
/// [`crate::WamrEngine::instance_export_memory`] and drop them (via
/// `release_memory`) before releasing the parent instance — matching
/// wasmtime's borrow semantics on `wasmtime::Memory`.
#[cfg(feature = "wamr")]
pub struct WamrMemoryRef {
    /// Raw WAMR module-instance pointer copied from the parent
    /// [`WamrInstance`]. Duplication is safe because WAMR's module
    /// instance is a heap-allocated struct owned by the SDK's
    /// `Instance`, and its address is stable across the SDK handle's
    /// lifetime (WAMR never relocates instances).
    pub(crate) instance_ptr: wamr_sys::wasm_module_inst_t,
}
#[cfg(feature = "wamr")]
// SAFETY: WAMR internally synchronizes memory access.
unsafe impl Send for WamrMemoryRef {}
#[cfg(feature = "wamr")]
// SAFETY: same reasoning as `Send`.
unsafe impl Sync for WamrMemoryRef {}

/// Default-build placeholder — see [`WamrModule`].
#[cfg(not(feature = "wamr"))]
pub struct WamrMemoryRef {
    _private: (),
}

/// Exported table reference. WAMR SDK has no `Table` wrapper today —
/// same treatment as [`WamrMemoryRef`].
#[cfg(feature = "wamr")]
pub struct WamrTableRef {
    /// Raw parent instance pointer — see [`WamrMemoryRef::instance_ptr`].
    pub(crate) instance_ptr: wamr_sys::wasm_module_inst_t,
}
#[cfg(feature = "wamr")]
// SAFETY: WAMR internally synchronizes table access.
unsafe impl Send for WamrTableRef {}
#[cfg(feature = "wamr")]
// SAFETY: same reasoning as `Send`.
unsafe impl Sync for WamrTableRef {}

/// Default-build placeholder — see [`WamrModule`].
#[cfg(not(feature = "wamr"))]
pub struct WamrTableRef {
    _private: (),
}

/// Exported global reference. WAMR SDK has no `Global` wrapper today.
#[cfg(feature = "wamr")]
pub struct WamrGlobalRef {
    /// Raw parent instance pointer — see [`WamrMemoryRef::instance_ptr`].
    pub(crate) instance_ptr: wamr_sys::wasm_module_inst_t,
}
#[cfg(feature = "wamr")]
// SAFETY: WAMR internally synchronizes global access.
unsafe impl Send for WamrGlobalRef {}
#[cfg(feature = "wamr")]
// SAFETY: same reasoning as `Send`.
unsafe impl Sync for WamrGlobalRef {}

/// Default-build placeholder — see [`WamrModule`].
#[cfg(not(feature = "wamr"))]
pub struct WamrGlobalRef {
    _private: (),
}
