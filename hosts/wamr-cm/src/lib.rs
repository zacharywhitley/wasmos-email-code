//! Native [`wasmcm_host_api::HostEngine`] implementation over WAMR.
//!
//! Sibling of [`adapters/wasmtime-core`](../../adapters/wasmtime-core)
//! (wasmtime as a Core-engine). Same trait — [`wasmcm_host_api::HostEngine`]
//! — different backend. Portable Component Model semantics run inside
//! [`wasmcm-runtime`](../../crates/wasmcm-runtime) as ordinary core-Wasm
//! that this engine loads and calls; there is no wit-bindgen shim and no
//! nested wasmtime instance for CM composition.
//!
//! See [`docs/decisions/ADR-014-provider-architecture.md`](../../docs/decisions/ADR-014-provider-architecture.md)
//! for the design decision that replaced the previous "wasmtime-shim"
//! topology (ADR-013 Blocker 3, superseded).
//!
//! ## Surviving ADR-013 Blockers
//!
//! The ADR-014 refactor drops Blocker 3; Blockers 1 and 2 still apply:
//!
//! 1. **Missing SDK surface** — [`ffi`] wraps the raw `wamr-sys`
//!    symbols the SDK does not expose yet (memory helpers, address
//!    translation, memory grow). Where a C symbol is genuinely absent
//!    from the pinned `wamr-sys` version, the corresponding trait
//!    method returns [`wasmcm_host_api::Error::UnsupportedFeature`]
//!    naming the missing symbol.
//!
//! 2. **Import model** — [`dispatcher::DispatcherPool`] reserves
//!    [`dispatcher::POOL_SIZE`] native-symbol slots at engine init and
//!    dispatches each into a runtime-owned callback table by index.
//!    Wiring the pool into
//!    [`wasmcm_host_api::HostEngine::create_host_func`] is a follow-up
//!    landing; today those methods return `UnsupportedFeature`.
//!
//! See the crate `README.md` for the full picture.

#![warn(missing_docs)]

use core::cell::RefCell;

use wasmcm_host_api::engine::HostFuncCallback;
use wasmcm_host_api::{
    Error, ExternalType, FuncHandle, FuncKind, FuncType, GlobalKind, GlobalType, HandleTable,
    InstanceKind, MemoryKind, MemoryType, ModuleKind, TableKind, TableType, TrapCode, ValType,
};

#[cfg(feature = "wamr")]
use wasmcm_host_api::HostEngine;

pub mod dispatcher;
pub mod ffi;
mod host_engine_impl;
pub mod resources;
#[cfg(feature = "wamr")]
mod trampoline;

/// Re-export of the ADR-016 proxy injector, split into
/// `wasmcm-wamr-proxy` so consumer `build.rs` scripts can pull it
/// without dragging `wamr-sys` / cmake.  The runtime-side use in
/// [`WamrEngine::compile_with_proxies`] uses the same fn.
pub use wasmcm_wamr_proxy::{inject_wamr_proxies, InjectError};
/// Re-export the module so lookups against `crate::proxy_inject::*`
/// (e.g. the `NULL_FUNCREF_SENTINEL` constant used in
/// `HostEngine::table_grow` / `table_set` routing) still resolve.
pub use wasmcm_wamr_proxy as proxy_inject;

pub use dispatcher::{
    new_dispatcher_registry, ActiveDispatcher, CallbackEntry, CallbackTable, DispatcherPool,
    DispatcherRegistry, POOL_SIZE,
};

use resources::{
    WamrFunctionRef, WamrGlobalRef, WamrInstance, WamrMemoryRef, WamrModule, WamrTableRef,
};

// Blocker-2 guest→host callback trampoline + ADR-015 D-3 caller-mediated
// HostEngine view (`WamrCallerEngine`) + the WAMR-facing helper functions
// they need live in the sibling `trampoline` module. See
// `src/trampoline.rs`.


// ---------------------------------------------------------------------------
// Tables — six generation-checked HandleTable slots, one per resource kind.
//
// Mirrors `adapters/wasmtime-core/src/handle.rs::Tables`.
// ---------------------------------------------------------------------------

/// Six generation-checked tables — one per resource kind.
struct Tables {
    modules: HandleTable<WamrModule, ModuleKind>,
    instances: HandleTable<WamrInstance, InstanceKind>,
    funcs: HandleTable<WamrFunctionRef, FuncKind>,
    memories: HandleTable<WamrMemoryRef, MemoryKind>,
    tables: HandleTable<WamrTableRef, TableKind>,
    globals: HandleTable<WamrGlobalRef, GlobalKind>,
}

impl Tables {
    fn new() -> Self {
        Self {
            modules: HandleTable::new(),
            instances: HandleTable::new(),
            funcs: HandleTable::new(),
            memories: HandleTable::new(),
            tables: HandleTable::new(),
            globals: HandleTable::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// WamrEngine — the ADR-014 CoreRuntime shape for WAMR.
// ---------------------------------------------------------------------------

/// Native [`HostEngine`] implementation backed by WAMR.
///
/// The engine owns six generation-checked handle tables (one per kind
/// in [`wasmcm_host_api::handle`]) plus, under `--features wamr`, a
/// process-global dispatcher pool and ambient-dispatcher registry
/// carried forward from ADR-013 Blocker 2.
///
/// # Interior mutability
///
/// Every [`HostEngine`] method takes `&self`, but every mutating
/// operation on the handle tables needs `&mut`. We wrap `Tables` in a
/// `RefCell`, following the same pattern the wasmtime-core adapter
/// uses. WAMR itself is a process singleton (see
/// `resources::wamr_runtime`), not owned by the engine — so no
/// second cell is needed for a "store" analogue.
pub struct WamrEngine {
    tables: RefCell<Tables>,
    /// Dispatcher pool for the ADR-013 Blocker-2 native-symbol path.
    /// Held even under `--no-default-features` so consumers can inspect
    /// pool capacity without pulling in the WAMR C sources.
    dispatcher_pool: DispatcherPool,
    /// Registry recording the currently-installed ambient dispatcher.
    dispatcher_registry: DispatcherRegistry,
    /// Per-slot callback storage paired with `dispatcher_pool`. A
    /// `create_host_func{,_ext,_async}` call reserves a pool slot and
    /// installs the corresponding [`CallbackEntry`] here; `call`
    /// dispatches through it when the [`FuncHandle`] wraps a
    /// [`resources::WamrFunctionRef::Callback`]. See
    /// [`dispatcher::CallbackTable`].
    callback_table: CallbackTable,
    /// Every native-symbol batch this engine has registered with WAMR
    /// via `wasm_runtime_register_natives_raw`, kept alive for the
    /// engine's lifetime.  On [`Drop`] we walk this list and call
    /// `wasm_runtime_unregister_natives` for each entry so the pinned
    /// wamr-sys v1.1.0 API can reclaim its side of the registration
    /// table.  See [`RegisteredNativesBatch`] for the ownership story.
    #[cfg(feature = "wamr")]
    registered_natives: RefCell<Vec<RegisteredNativesBatch>>,
    /// Dispatcher-callback registry for `ExternBinding::Func` imports.
    /// Maps guest-assigned `callback_id → HostFuncCallback`.  Consumers
    /// populate via [`WamrEngine::register_dispatcher_callback`] before
    /// `instantiate`; the trampoline body looks up the callback here
    /// when the invoked import's slot holds a
    /// `CallbackEntry::DispatcherId` variant.
    ///
    /// See ADR-013 Blocker 2's "dispatcher-callback pattern" and the
    /// `ExternBinding::Func` docs in `crates/wasmcm-host-api/src/extern_import.rs`
    /// — this closes the workspace-wide deferral where every backend
    /// (wasmtime-core, mock, WAMR) previously refused the binding.
    /// Named `_map` to distinguish from `dispatcher_registry`
    /// (the ambient-dispatcher / trampoline-recording registry from
    /// ADR-013 Blocker 2).
    dispatcher_callback_map: RefCell<std::collections::HashMap<u64, HostFuncCallback>>,
}

/// One `wasm_runtime_register_natives_raw` batch's worth of owned
/// storage — held on [`WamrEngine::registered_natives`] so all the C
/// pointers WAMR captured at registration time stay valid for the
/// engine's lifetime and can be cleanly torn down on drop.
///
/// WAMR does not copy either the module_name string, the per-symbol
/// name / signature strings, or the `NativeSymbol` array — every
/// registered pointer must outlive every future guest instantiation
/// that references the import.  Holding them here (instead of the
/// prior `Box::leak` approach) means dropping the engine drops the
/// batch — after we've called `wasm_runtime_unregister_natives` on
/// the same (module_name, symbols_ptr) pair WAMR was handed.
#[cfg(feature = "wamr")]
struct RegisteredNativesBatch {
    /// WAMR import module_name (`imp.key.module` — e.g. `"env"`).
    /// `NativeSymbol.attachment` per entry carries the callback-table
    /// slot id; recovering that at unregister-time is not needed
    /// because WAMR looks up by (module_name, symbols_ptr) alone.
    module_name: std::ffi::CString,
    /// Per-symbol name storage (`imp.key.name` for each `CoreFunc`
    /// import in this batch).  `NativeSymbol.symbol` pointers point
    /// into these; must not move or drop before unregister.
    #[allow(dead_code)]
    symbol_names: Vec<std::ffi::CString>,
    /// Per-symbol signature strings.  `NativeSymbol.signature`
    /// pointers point into these; same lifetime story.
    #[allow(dead_code)]
    signatures: Vec<std::ffi::CString>,
    /// The `NativeSymbol` array WAMR was handed at register time.
    /// Boxed so its heap slot is stable across engine moves; the raw
    /// pointer + length below capture what WAMR still holds.
    symbols: Box<[wamr_sys::NativeSymbol]>,
}

impl Default for WamrEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WamrEngine {
    /// Build a fresh engine.
    ///
    /// Construction is infallible on purpose — WAMR's process-global
    /// runtime is initialised lazily on first `compile` (via
    /// `resources::wamr_runtime`) so the engine can be built inside a
    /// binary that then decides at runtime whether to pull in the WAMR
    /// C sources.
    #[must_use]
    pub fn new() -> Self {
        let engine = Self {
            tables: RefCell::new(Tables::new()),
            dispatcher_pool: DispatcherPool::new(),
            dispatcher_registry: new_dispatcher_registry(),
            callback_table: CallbackTable::new(),
            #[cfg(feature = "wamr")]
            registered_natives: RefCell::new(Vec::new()),
            dispatcher_callback_map: RefCell::new(std::collections::HashMap::new()),
        };
        engine.init_callback_pool();
        engine
    }

    /// One-shot init hook for the ADR-013 Blocker-2 callback pool.
    ///
    /// Today this is a no-op — reservation happens lazily inside
    /// `create_host_func{,_ext,_async}`. The hook is called from
    /// [`WamrEngine::new`] so that a future landing which needs to
    /// register the 256 `wasmcm_dispatcher_N` native symbols against
    /// WAMR (via [`ffi::native::register_native_symbol_pool`]) has a
    /// canonical single call-site to hang the registration off.
    ///
    /// The WAMR-side wiring, when landed, will look like:
    ///
    /// - Build a `Box::leak`'d 256-entry `NativeSymbol` array whose
    ///   entries share one `extern "C" fn wamr_dispatch_trampoline`
    ///   pointer and carry `attachment = slot as *mut c_void`.
    /// - Call `ffi::native::register_native_symbol_pool("wasmcm",
    ///   symbols)` once at engine construction.
    /// - The trampoline retrieves its slot id via
    ///   `wasm_runtime_get_function_attachment(exec_env)` and
    ///   dispatches through `callback_table`.
    ///
    /// Not wired today because `instantiate` still rejects
    /// function-binding imports at the top of the function (see the
    /// `ExternBinding::Func` / `ExternBinding::CoreFunc` guard); the
    /// create-side machinery in `install_callback_slot` is
    /// exercisable via `call(handle, args)` regardless.
    fn init_callback_pool(&self) {
        // Placeholder — see the doc comment above for the shape of
        // the follow-up landing that fills this in.
    }

    /// Borrow the dispatcher pool. Callers wire the pool's reserved
    /// native symbols into WAMR's global native-symbol table at engine
    /// init — see [`dispatcher::DispatcherPool`] and ADR-013 Blocker 2.
    #[must_use]
    pub fn dispatcher_pool(&self) -> &DispatcherPool {
        &self.dispatcher_pool
    }

    /// Borrow the per-slot callback table paired with the pool. Wired
    /// up by `create_host_func{,_ext,_async}`; dispatched through by
    /// `call` when the [`FuncHandle`] resolves to a
    /// [`resources::WamrFunctionRef::Callback`] arm.
    #[must_use]
    pub fn callback_table(&self) -> &CallbackTable {
        &self.callback_table
    }

    /// Borrow the ambient-dispatcher registry.
    #[must_use]
    pub fn dispatcher_registry(&self) -> DispatcherRegistry {
        self.dispatcher_registry.clone()
    }

    /// Register a dispatcher-indirected host callback keyed by the
    /// guest-assigned `callback_id`.  Populate before
    /// [`HostEngine::instantiate`] when the module imports funcs via
    /// `ExternBinding::Func(FuncBinding { ty, callback_id })`.
    ///
    /// Multiple imports may share a callback_id (the dispatcher
    /// pattern lets the guest indirect through one shared body);
    /// this method's registration is idempotent — the last-installed
    /// closure for a given id wins.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedFeature`] if the engine's internal
    /// registry lock is poisoned (should not happen; documented for
    /// API completeness).
    pub fn register_dispatcher_callback(
        &self,
        callback_id: u64,
        callback: HostFuncCallback,
    ) -> Result<(), Error> {
        self.dispatcher_callback_map
            .borrow_mut()
            .insert(callback_id, callback);
        Ok(())
    }

    /// Look up a previously-registered dispatcher callback.  The
    /// WAMR trampoline uses this at guest-call time when the slot's
    /// [`CallbackEntry::DispatcherId`] variant fires.
    #[must_use]
    pub fn dispatcher_callback(&self, callback_id: u64) -> Option<HostFuncCallback> {
        self.dispatcher_callback_map
            .borrow()
            .get(&callback_id)
            .cloned()
    }

    /// Compile `bytes` after injecting the ADR-016 proxy exports for
    /// every funcref-typed exported table.  Convenience wrapper for
    /// [`inject_wamr_proxies`] + [`HostEngine::compile`] per ADR-016
    /// §5 — one call replaces the two-call pattern most consumers
    /// otherwise need.
    ///
    /// Guests that already export the proxies (either hand-authored
    /// or emitted by a wasmcm-aware guest crate) can use
    /// [`HostEngine::compile`] directly; the injector's
    /// `ExportCollision` guard would otherwise trip.
    ///
    /// # Errors
    ///
    /// - [`Error::Compile`] wrapping the underlying [`InjectError`]
    ///   detail when the injector rejects the input.  The compile
    ///   itself uses the same error mapping as [`HostEngine::compile`].
    #[cfg(feature = "wamr")]
    pub fn compile_with_proxies(
        &self,
        bytes: &[u8],
    ) -> Result<wasmcm_host_api::ModuleHandle, Error> {
        let rewritten = crate::proxy_inject::inject_wamr_proxies(bytes)
            .map_err(|e| Error::Compile(format!("ADR-016 proxy injection failed: {e}")))?;
        <Self as HostEngine>::compile(self, &rewritten)
    }

    /// Default-build stub for `compile_with_proxies` — enable the
    /// `wamr` feature for the real body.
    #[cfg(not(feature = "wamr"))]
    pub fn compile_with_proxies(
        &self,
        _bytes: &[u8],
    ) -> Result<wasmcm_host_api::ModuleHandle, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; compile_with_proxies requires \
             the WAMR SDK.  Enable the `wamr` feature and rebuild.",
        ))
    }

    // -----------------------------------------------------------------
    // Internal helper — the shared body of the three create_host_func*
    // trait methods.
    //
    // All three arms follow the same steps:
    //   1. Reserve a slot in `dispatcher_pool`.
    //   2. Install the entry in `callback_table` at that slot.
    //   3. Insert a `WamrFunctionRef::Callback { slot }` into the
    //      `funcs` handle table.
    //   4. Return the resulting `FuncHandle`.
    // -----------------------------------------------------------------

    fn install_callback_slot(&self, entry: CallbackEntry) -> Result<FuncHandle, Error> {
        // The pool's `callback_id` field is informational only — the
        // pool records it for `active_slots()` but never reads it back.
        // Pass a placeholder; the slot index IS the identifier that
        // matters everywhere else in the crate.
        let slot = self.dispatcher_pool.reserve(0).map_err(|e| {
            Error::UnsupportedFeature(format!(
                "wasmcm-cm-host-wamr: {e} — see hosts/wamr-cm/src/dispatcher.rs",
            ))
        })?;
        self.callback_table.install(slot, entry)?;
        let handle = self
            .tables
            .borrow_mut()
            .funcs
            .insert(WamrFunctionRef::Callback {
                slot: slot as u32,
            });
        Ok(handle)
    }
}

// ---------------------------------------------------------------------------
// Error mapping helpers.
// ---------------------------------------------------------------------------

#[cfg(feature = "wamr")]
fn compile_err(e: impl core::fmt::Display) -> Error {
    Error::Compile(e.to_string())
}

#[cfg(feature = "wamr")]
fn uninstantiable_err(e: impl core::fmt::Display) -> Error {
    Error::Uninstantiable(e.to_string())
}

#[cfg(feature = "wamr")]
#[allow(dead_code)]
fn io_err(e: impl core::fmt::Display) -> Error {
    Error::Io(e.to_string())
}

#[cfg(feature = "wamr")]
fn trap_err(e: impl core::fmt::Display) -> Error {
    Error::Trap(TrapCode::Other(e.to_string()))
}

fn unsupported(msg: &str) -> Error {
    Error::UnsupportedFeature(msg.to_string())
}

/// Map a [`ffi::FfiError`] into the host-api [`Error`]. Address
/// translation and out-of-bounds hits become `Trap(MemoryOutOfBounds)`;
/// everything else surfaces as `UnsupportedFeature` (or `Io` when it's
/// clearly a build-config issue).
#[allow(dead_code)]
fn ffi_to_engine_err(e: ffi::FfiError) -> Error {
    match e {
        ffi::FfiError::OutOfBounds { .. } => Error::Trap(TrapCode::MemoryOutOfBounds),
        ffi::FfiError::NotBuilt => Error::UnsupportedFeature(
            "hosts/wamr-cm built without --features wamr; enable it for this op".to_string(),
        ),
        ffi::FfiError::WamrCall { call, detail } => Error::UnsupportedFeature(format!(
            "WAMR C call {call} unavailable: {detail}"
        )),
    }
}

/// Bridge a bare-kind [`ffi::reflection::ImportExportKind`] into a
/// host-api [`ExternalType`] carrying default-valued type-detail arms.
/// The v1.0.0 `wamr-sys` tag does NOT expose the detailed-type union on
/// `wasm_import_type` / `wasm_export_type`; callers relying on precise
/// arities should re-parse the module themselves. See ADR-013 Blocker
/// 1.
#[allow(dead_code)]
fn kind_to_external_type(k: ffi::reflection::ImportExportKind) -> ExternalType {
    use ffi::reflection::ImportExportKind as K;
    match k {
        K::Function => ExternalType::Func(FuncType {
            params: Vec::new(),
            results: Vec::new(),
        }),
        K::Memory => ExternalType::Memory(MemoryType {
            min_pages: 0,
            max_pages: None,
            shared: false,
            is64: false,
        }),
        K::Table => ExternalType::Table(TableType {
            element: ValType::FuncRef,
            min: 0,
            max: None,
        }),
        K::Global => ExternalType::Global(GlobalType {
            content: ValType::I32,
            mutable: false,
        }),
    }
}


// ---------------------------------------------------------------------------
// ADR-014 Phase 5 provider wrapper — WamrPortableRuntime
//
// Mirrors `hosts/wasmtime-core/src/lib.rs::WasmtimeCoreRuntime`. Wraps
// `Runtime<WamrEngine>` behind the `ComponentRuntime` trait so the
// provider-selection layer (`wasmcm-selector`) can route to it under
// the `"wamr-portable"` provider identity.
// ---------------------------------------------------------------------------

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
