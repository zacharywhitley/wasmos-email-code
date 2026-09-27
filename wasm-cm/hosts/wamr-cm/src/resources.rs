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
    /// Original wasm bytes retained so that `instantiate` can
    /// re-load the module AFTER `wasm_runtime_register_natives`
    /// has recorded the callback imports. WAMR resolves imports
    /// against the registered-natives table at LOAD time (not
    /// instantiate); the initial load in `compile` sees an empty
    /// native table for callback-import names, so we re-load
    /// after registration to give the loader a fresh chance to
    /// resolve them.
    pub(crate) bytes: Vec<u8>,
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
    /// Roadmap-post-second-adapter A1b Slice 5 fix (2026-09-26):
    /// raw `wasm_function_inst_t` of the module's `_initialize`
    /// export, if it has one. WAMR auto-calls `_initialize` at
    /// `wasm_runtime_instantiate` time when the module imports
    /// WASI (see `interpreter/wasm_runtime.c` around line 1401);
    /// wasmcm-runtime's `deferred_reactor_init` also calls it via
    /// `HostEngine::call`, which trips libtpms's re-entry guard.
    /// wamr-cm-host now compares the `HostEngine::call` target
    /// against this cached ptr and short-circuits with Ok(())
    /// when they match — WAMR already did the work. Null when the
    /// module has no `_initialize` export (either non-reactor or
    /// non-WASI).
    #[allow(dead_code)] // populated during instantiate; read in call
    pub(crate) initialize_func: wamr_sys::wasm_function_inst_t,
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
    /// Raw `wasm_function_inst_t` + parent-instance handle.
    ///
    /// **Why raw, not the SDK's `Function`**: `wamr-rust-sdk` v1.0.0's
    /// `Function::call` sizes the `argv` `Vec<u32>` to just `argc`
    /// (parameter cell count).  For a function whose parameters
    /// occupy fewer cells than its results, WAMR's
    /// `wasm_runtime_call_wasm` writes the return value at
    /// `argv[0]` — dereferencing a `Vec::new().as_mut_ptr()` for a
    /// 0-arg / i32-result function SIGSEGVs.  Storing the raw
    /// `wasm_function_inst_t` lets `HostEngine::call` drive
    /// `wasm_runtime_call_wasm` directly with a properly-sized argv
    /// buffer (`max(argc, result_slots)`).
    Sdk {
        /// Handle to the parent instance stored in the engine's
        /// `instances` HandleTable.  Looked up on demand at call
        /// time for `wasm_runtime_get_exec_env_singleton` +
        /// `wasm_runtime_get_exception`.
        parent_instance: wasmcm_host_api::InstanceHandle,
        /// The exported function's raw `wasm_function_inst_t`
        /// pointer.  Obtained via `wasm_runtime_lookup_function`;
        /// invalidated when the parent instance is dropped.
        func_inst: wamr_sys::wasm_function_inst_t,
        /// If this Sdk row was minted by `HostEngine::table_get(t,
        /// index)`, the provenance is preserved here so that a
        /// subsequent `HostEngine::table_grow(t, delta, Value::
        /// FuncRef(Some(fh)))` or `HostEngine::table_set(t, dst,
        /// Value::FuncRef(Some(fh)))` on the SAME table can
        /// reproject via the ADR-016 `_grow_at_` / `_set_at_`
        /// proxies.  `None` for Sdk rows minted by
        /// `instance_export_func` — those funcs don't have a
        /// table-slot origin the proxy convention can use.
        origin: Option<TableFuncRefOrigin>,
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

/// Provenance record for a `WamrFunctionRef::Sdk` row minted from a
/// `HostEngine::table_get(table, index)` call.  ADR-016's non-null
/// `Value::FuncRef(Some(fh))` init routing uses this to reproject the
/// FuncHandle through the guest's `_grow_at_` / `_set_at_` proxies —
/// the proxy takes an i32 source-slot rather than a funcref value
/// (WASM's `ref.func` opcode takes an immediate, not a runtime
/// value, so this is the only way to reference a funcref through
/// the raw-natives ABI on WAMR).
#[cfg(feature = "wamr")]
#[derive(Debug, Clone, Copy)]
pub struct TableFuncRefOrigin {
    /// Handle of the source table `table_get` was called on.
    pub source_table: wasmcm_host_api::TableHandle,
    /// Slot index within that table.
    pub source_index: u32,
}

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
    /// Export name used to re-fetch the `wasm_table_inst_t` on each
    /// op via `wasm_runtime_get_export_table_inst`.  Retained here
    /// because `wasm_table_inst_t` is a value struct (not a stable
    /// pointer) — WAMR expects callers to re-fetch it as needed.
    pub(crate) export_name: String,
    /// The parent `InstanceHandle` this table was projected out of.
    /// `HostEngine::table_get` needs this so a non-null funcref result
    /// can be materialised as a `WamrFunctionRef::Sdk` row — which
    /// stores `parent_instance: InstanceHandle` so
    /// `HostEngine::call` can re-borrow the parent from the engine's
    /// HandleTable at dispatch time.
    pub(crate) parent_instance: wasmcm_host_api::InstanceHandle,
    /// ADR-016 proxy for `table.grow` on this table, cached at
    /// `instance_export_table` time via a best-effort lookup of the
    /// `__wasmcm_proxy__table_grow__<export_name>` export.  `None`
    /// means the guest didn't declare the proxy; `HostEngine::table_grow`
    /// then returns `UnsupportedFeature` with a diagnostic naming the
    /// missing symbol.
    pub(crate) grow_proxy: Option<wasmcm_host_api::FuncHandle>,
    /// ADR-016 proxy for `table.set` on this table.  Same shape /
    /// semantics as `grow_proxy` but resolves to
    /// `__wasmcm_proxy__table_set_funcref__<export_name>`.
    pub(crate) set_proxy: Option<wasmcm_host_api::FuncHandle>,
    /// ADR-016 non-null-init grow proxy —
    /// `__wasmcm_proxy__table_grow_at__<export_name>(delta, src_slot)
    /// -> prev_size`.  Used by `HostEngine::table_grow` when the
    /// caller passes a `Value::FuncRef(Some(fh))` init whose
    /// FuncHandle was minted from `table_get` on THIS table — the
    /// FuncHandle's `origin.source_index` becomes the proxy's
    /// `src_slot` arg.  See [`TableFuncRefOrigin`].
    pub(crate) grow_at_proxy: Option<wasmcm_host_api::FuncHandle>,
    /// ADR-016 non-null-value set proxy —
    /// `__wasmcm_proxy__table_set_at__<export_name>(dst_slot,
    /// src_slot)`.  Same shape as `grow_at_proxy` for
    /// `HostEngine::table_set`.
    pub(crate) set_at_proxy: Option<wasmcm_host_api::FuncHandle>,
    /// ADR-016 externref-null grow proxy —
    /// `__wasmcm_proxy__table_grow_externref__<export_name>(delta)
    /// -> prev_size`.  Present only for externref-typed tables;
    /// funcref tables get the `_grow` + `_grow_at_` pair instead.
    pub(crate) grow_externref_proxy: Option<wasmcm_host_api::FuncHandle>,
    /// ADR-016 externref-null set proxy —
    /// `__wasmcm_proxy__table_set_externref__<export_name>(dst_slot)`.
    pub(crate) set_externref_proxy: Option<wasmcm_host_api::FuncHandle>,
    /// ADR-016 externref-value grow proxy —
    /// `__wasmcm_proxy__table_grow_externref_val__<export_name>(delta, init)`
    /// where `init` is `externref`.  Wired paired with
    /// `HostEngine::call`'s externref argv marshaling.
    pub(crate) grow_externref_val_proxy: Option<wasmcm_host_api::FuncHandle>,
    /// ADR-016 externref-value set proxy —
    /// `__wasmcm_proxy__table_set_externref_val__<export_name>(dst, val)`
    /// where `val` is `externref`.
    pub(crate) set_externref_val_proxy: Option<wasmcm_host_api::FuncHandle>,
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
    /// Export name used to re-fetch the `wasm_global_inst_t` on each
    /// op via `wasm_runtime_get_export_global_inst`.
    pub(crate) export_name: String,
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
