//! host:wamr — native implementation of the WAMR primitive surface.
//!
//! Parallel of `wasmos-runtime` but for the WAMR backend. A native
//! embedder (like a future `wamr-cli`) links this crate and can then
//! host `adapter-wamr.wasm` in wasmtime, satisfying its `host:wamr`
//! imports with real WAMR SDK calls.
//!
//! ## Status
//!
//! - `default`: skeleton only. Every SDK-touching body is `todo!()`.
//!   Compiles anywhere without WAMR.
//! - `--features wamr`: real bodies via `wamr-rust-sdk` (git). The
//!   crate pulls WAMR C sources and builds them via cmake.
//!
//! ## Design note: the runtime is a process singleton
//!
//! WAMR's `wasm_runtime_init` / `wasm_runtime_destroy` are global —
//! only ONE runtime lives per process. To keep the wasmtime resource
//! model happy (each `WamrRuntime` handle is a separate resource
//! stored in a `ResourceTable`), the actual `wamr_rust_sdk::Runtime`
//! sits in a `OnceLock`. Every `WamrRuntime` handle references it;
//! constructing another handle is a no-op if one already exists.
//!
//! Module / Instance / Function similarly use `'static` lifetimes
//! after being tied to the shared global runtime — sound because
//! the runtime cannot be dropped while any of them are live.

// WAMR SDK FFI (wamr-sys) — the whole point of the crate. See
// workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

#[cfg(feature = "wamr")]
use std::sync::OnceLock;

// -----------------------------------------------------------------------------
// Global runtime singleton (feature = "wamr" only)
// -----------------------------------------------------------------------------

/// Newtype wrapping `Runtime` with an unsafe `Sync` impl for the
/// process-global slot. `wamr_rust_sdk::Runtime` contains raw C
/// pointers (`*mut c_void`, `*const i8`) that aren't auto-Sync;
/// WAMR itself synchronizes internally when built with thread-mgr
/// or pthread support, which the SDK's default build enables.
#[cfg(feature = "wamr")]
pub(crate) struct GlobalRuntime(pub(crate) wamr_rust_sdk::runtime::Runtime);
#[cfg(feature = "wamr")]
unsafe impl Sync for GlobalRuntime {}
#[cfg(feature = "wamr")]
unsafe impl Send for GlobalRuntime {}

#[cfg(feature = "wamr")]
pub(crate) static GLOBAL_RUNTIME: OnceLock<GlobalRuntime> = OnceLock::new();

/// Idempotently ensure this OS thread has WAMR's per-thread env
/// initialized. tokio's multi-thread scheduler moves async tasks
/// between worker threads at yield points, and every worker thread
/// that touches WAMR state (Instance instantiate, Function::call,
/// module load) must have `wasm_runtime_init_thread_env()` called
/// on it first. WAMR internally guards against double-init — the
/// call is a no-op if the env is already up.
///
/// Called at the top of every host-wamr function that reaches into
/// the SDK. Cost is a single TLS lookup + branch when already
/// initialized.
#[cfg(feature = "wamr")]
pub(crate) fn ensure_thread_env() {
    let ok = unsafe { wamr_sys::wasm_runtime_init_thread_env() };
}

// -----------------------------------------------------------------------------
// Resource wrappers
// -----------------------------------------------------------------------------

/// Handle representing "a WAMR runtime is available." All handles
/// point at the same process-global runtime.
pub struct WamrRuntime {
    _private: (),
}

#[cfg(feature = "wamr")]
pub struct WamrModule {
    pub(crate) inner: wamr_rust_sdk::module::Module,
}
// SAFETY: wamr-rust-sdk's Module contains raw C pointers; WAMR
// itself synchronizes when built with thread-mgr. Same reasoning
// as GlobalRuntime.
#[cfg(feature = "wamr")]
unsafe impl Send for WamrModule {}
#[cfg(feature = "wamr")]
unsafe impl Sync for WamrModule {}

#[cfg(not(feature = "wamr"))]
pub struct WamrModule {
    _private: (),
}

#[cfg(feature = "wamr")]
pub struct WamrInstance {
    pub(crate) inner: wamr_rust_sdk::instance::Instance,
}
#[cfg(feature = "wamr")]
unsafe impl Send for WamrInstance {}
#[cfg(feature = "wamr")]
unsafe impl Sync for WamrInstance {}

#[cfg(not(feature = "wamr"))]
pub struct WamrInstance {
    _private: (),
}

#[cfg(feature = "wamr")]
pub struct WamrFunction {
    pub(crate) inner: wamr_rust_sdk::function::Function,
    /// Raw pointer to the module instance this function was resolved
    /// from. Copied at find_export time so Function::call doesn't
    /// need to look up the instance separately — the WIT signature
    /// doesn't thread the instance through.
    ///
    /// Sound because WAMR module-instance pointers are stable for the
    /// lifetime of the instance, and the instance IS kept alive in
    /// the resource table until adapter-wamr's InstanceRes drops.
    pub(crate) inst_ptr: *mut core::ffi::c_void,
}
#[cfg(feature = "wamr")]
unsafe impl Send for WamrFunction {}
#[cfg(feature = "wamr")]
unsafe impl Sync for WamrFunction {}

#[cfg(not(feature = "wamr"))]
pub struct WamrFunction {
    _private: (),
}

/// State passed to wasmtime's linker for host:wamr registration.
/// Matches the shape of `wasmos_runtime::internal::HostState` — a
/// `ResourceTable` for wasm-facing resource handles and enough
/// context to look them up.
pub struct HostState {
    pub table: wasmtime::component::ResourceTable,
    /// Rep of the most recently pushed WamrInstance. Populated by
    /// HostInstance::new. Function::call reads this to find "the
    /// current instance" — the WIT signature doesn't thread the
    /// instance handle through, and WAMR's `call_function` requires
    /// both a function pointer and an instance pointer. Adequate
    /// for adapter-wamr's single-instance-at-a-time usage.
    pub last_instance_rep: Option<u32>,
}

impl HostState {
    pub fn new() -> Self {
        HostState {
            table: wasmtime::component::ResourceTable::new(),
            last_instance_rep: None,
        }
    }
}

impl Default for HostState {
    fn default() -> Self {
        Self::new()
    }
}

// -----------------------------------------------------------------------------
// SDK-wrapping free-function surface
//
// Body lives in `sdk.rs`. Grouped there: the runtime lifecycle, module
// load / import / export walks, instance construction + function call,
// the WASI ctx attach, AoT format sniff, and the shared `WamrError`
// type + `map_err` bridge. All public items are re-exported at the
// crate root so downstream embedders keep addressing them as
// `host_wamr::…`; the bindgen'd `impl host::wamr::…` blocks below
// thin-wrap them.
// -----------------------------------------------------------------------------

mod sdk;

#[cfg(feature = "wamr")]
pub(crate) use sdk::map_err;
pub use sdk::{
    function_call, instance_find_export, instance_new, is_aot, module_export_names,
    module_from_bytes, module_import_names, module_set_wasi_ctx, runtime_new, wasi_attach,
    ExecMode, WamrError, WamrValue, WasiCtx,
};

// -----------------------------------------------------------------------------
// native-symbols.wit — register host functions
//
// Body lives in `natives.rs`. The public free functions and portable types
// are re-exported at the crate root below so downstream embedders and the
// bindgen'd Host trait impls keep addressing them as `host_wamr::…` /
// `crate::…`. The two internal sub-modules (`deferred_natives`,
// `dispatch`) surface as `pub(crate)` for the state-machine tests and for
// the drain calls in `module_from_bytes` / `instance_new`.
// -----------------------------------------------------------------------------

mod natives;

pub(crate) use natives::deferred_natives;
#[cfg(test)]
pub(crate) use natives::dispatch;
pub use natives::{
    dispatch_install, dispatch_remove, native_symbol_register,
    native_symbol_register_with_dispatch, parse_signature_string, CallbackId, NativeSignature,
    ValType,
};

// -----------------------------------------------------------------------------
// Linker wiring (skeleton)
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// wasmtime bindgen — the host-side wit-bindgen for `host:wamr`.
// -----------------------------------------------------------------------------

wasmtime::component::bindgen!({
    // Bindgen path is relative to the CRATE root, so we point back
    // to the workspace's `wit/host-wamr/`.
    path: "../../wit/host-wamr",
    world: "runtime-host",
    with: {
        "host:wamr/runtime.runtime": WamrRuntime,
        "host:wamr/module.module": WamrModule,
        "host:wamr/instance.instance": WamrInstance,
        "host:wamr/instance.function": WamrFunction,
        // ADR-0007 Layer-1 — WebSocket resource backed by a sync
        // `tungstenite::WebSocket` behind an Arc<Mutex>. Sync all
        // the way down (no spawn_blocking needed on this lane) so
        // the mutex is just there to satisfy wasmtime's requirement
        // that resource types be Send + Sync.
        "wasmos:host/websocket.connection": WasmosWebsocketConnection,
    },
});

mod wit_impls;

pub use wit_impls::{add_to_linker, HostData};

// -----------------------------------------------------------------------------
// Layer-1 uniform host primitives — ADR 0004 `timers` + `http`, ADR 0007
// `websocket`
//
// Body lives in `layer1.rs`. The single public storage type
// (`WasmosWebsocketConnection` — bound to the WIT `connection` resource
// via the bindgen `with:` clause above) is re-exported at the crate
// root so the bindgen `with:` name resolves. The Host trait impls
// themselves need no re-export; wasmtime's linker discovers them
// through their trait implementation.
// -----------------------------------------------------------------------------

mod layer1;

pub use layer1::WasmosWebsocketConnection;

#[cfg(test)]
mod tests;
