//! The [`HostEngine`] trait — the whole boundary in one place.
//!
//! Every method mirrors a WIT primitive from
//! `wasmcm:host/core-engine@0.1.0`. Grouping is by resource kind
//! (modules / instances / functions / memory / tables / globals /
//! introspection), matching the WIT file's section order.
//!
//! Design notes:
//!
//! - **Single trait, not sub-traits or per-resource impl blocks.**
//!   Adapters implement the whole surface (~38 methods) as one unit,
//!   which matches the WIT semantics — a single "core engine" resource
//!   supplies every operation. Sub-traits would fragment the impl and
//!   force downstream `Box<dyn Trait>` types to combine bounds.
//! - **Handles are `Copy` and passed by value.** They are 8 bytes and
//!   have no aliasing rules; passing them by reference would just add
//!   indirection. The WIT `borrow<t>` semantics — the callee does not
//!   own the handle — are preserved implicitly because handles cannot
//!   be `Drop`ped in Rust; only the adapter's underlying table entry
//!   has a lifetime.
//! - **No wit-bindgen dependency.** The surface is small enough that
//!   hand-written bindings beat generated ones on ergonomics and let
//!   us keep the crate `no_std` + `thiserror`-only.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::capabilities::EngineCapabilities;
use crate::error::Error;
use crate::extern_import::ExternImport;
use crate::handle::{
    FuncHandle, GlobalHandle, InstanceHandle, MemoryHandle, ModuleHandle, TableHandle,
};
use crate::value::{ExternalType, FuncType, GlobalType, ImportKey, MemoryType, TableType, Value};

/// Callback closure used by [`HostEngine::create_host_func`] — the
/// engine invokes it whenever guest code calls the synthesized
/// [`FuncHandle`]. The closure receives args as core-Wasm [`Value`]s
/// and returns the results in the same shape.
///
/// The signature was frozen deliberately narrow (no `Caller`, no store
/// handle) so a host that never needs to re-enter the engine from
/// inside the callback pays no complexity for the escape hatch;
/// callers that DO need re-entry drive it through their own captured
/// state, not through a trait-supplied handle.
pub type HostFuncCallback =
    Arc<dyn Fn(&[Value]) -> Result<Vec<Value>, Error> + Send + Sync + 'static>;

/// Widened callback closure — the "ext" variant that receives a
/// borrow of the engine at dispatch time so the callback body can
/// read / write guest memory and invoke helper functions
/// (`cabi_realloc`, allocator wrappers) needed for memory-mode
/// aggregate signatures (`string`, `list<T>`, or aggregates
/// transitively containing them).
///
/// Introduced for holdout-3's memory-mode follow-up: the CM canon-
/// lower trampoline for a signature like
/// `wasmos:host/http.fetch(request) -> result<response, error>` needs
/// to lift `record { url: string, ..., body: list<u8> }` off the flat
/// wire — the URL and body live behind `(ptr, len)` pairs the guest
/// stashed in its linear memory before calling the imported function.
/// The narrow [`HostFuncCallback`] surface has no engine handle, so
/// closures wired through it cannot dereference those pointers; the
/// widened surface below closes that gap.
///
/// Adapters that participate in the memory-mode canon bridge
/// (currently the mock adapter) override
/// [`HostEngine::create_host_func_ext`]. Adapters that do not
/// participate (or that have not yet been ported to the widened
/// surface) inherit the default `UnsupportedFeature` return.
pub type HostFuncCallbackExt =
    Arc<dyn Fn(&dyn HostEngine, &[Value]) -> Result<Vec<Value>, Error> + Send + Sync + 'static>;

/// Async-callback variant — the "async" cousin of
/// [`HostFuncCallbackExt`], carrying the exact same per-call surface
/// (`&dyn HostEngine` + args) but flagged for the trampoline shape
/// that backs `canon lower` with `opts.callback = Some(_)` (M12e-
/// beta.3 fully-automatic callback invocation).
///
/// The engine-side shape is identical to [`HostFuncCallbackExt`] — a
/// synthesized func the guest can call — so an adapter that already
/// implements [`HostEngine::create_host_func_ext`] typically implements
/// [`HostEngine::create_host_func_async`] by delegating to the same
/// trampoline body. The naming split is intentional: the runtime
/// captures a callback-invoking closure that fires the resolved
/// `opts.callback` [`crate::handle::FuncHandle`] via `engine.call`
/// after the guest's async import returns, so the widened surface
/// makes the *intent* explicit at the trait boundary and avoids
/// conflating memory-mode aggregate marshalling (ext) with async-
/// callback firing (async).
///
/// The closure body:
/// 1. Runs the underlying host dispatch (whatever the CM import is
///    logically doing) and captures its return values.
/// 2. Invokes the resolved `opts.callback`
///    [`crate::handle::FuncHandle`] via
///    `engine.call(callback_handle, [event, waitable, payload])` —
///    the three-i32 signature the CM async-callback spec fixes.
/// 3. Returns the async-import's own result tuple onto the flat wire
///    (per the spec: a subtask handle or `void`).
///
/// Adapters that participate in the async-callback bridge override
/// [`HostEngine::create_host_func_async`]; adapters that do not
/// inherit the default `UnsupportedFeature` return.
pub type HostFuncCallbackAsync =
    Arc<dyn Fn(&dyn HostEngine, &[Value]) -> Result<Vec<Value>, Error> + Send + Sync + 'static>;

/// The complete host-facing core-Wasm engine interface.
///
/// Adapters (e.g. `adapters/mock`, `adapters/wasmtime-core`,
/// `adapters/endive/...`) implement this trait once. Downstream
/// runtime code programs against `dyn HostEngine` — no adapter-
/// specific types leak past this boundary.
///
/// Every operation is fallible where the WIT return type is
/// `result<_, error>`. Operations declared infallible in the WIT
/// (`func-type-of`, `memory-size-pages`, `module-imports`, ...) are
/// infallible here too. When an adapter cannot produce a value the
/// WIT declared infallible, that is a bug on the adapter's side —
/// it should have failed earlier at compile / instantiate.
///
/// This trait uses `dyn`-object-friendly method shapes (`&self`,
/// no generic type parameters, no `impl Trait`) so that
/// `Box<dyn HostEngine>` and `&dyn HostEngine` are legal.
pub trait HostEngine {
    // -----------------------------------------------------------------
    // Introspection.
    // -----------------------------------------------------------------

    /// Which core-Wasm proposals the underlying engine supports.
    /// Called at guest startup to reject components whose required
    /// features are absent.
    fn engine_capabilities(&self) -> EngineCapabilities;

    // -----------------------------------------------------------------
    // Modules.
    // -----------------------------------------------------------------

    /// Compile a core-Wasm module from its binary encoding.
    ///
    /// # Errors
    ///
    /// [`Error::Malformed`], [`Error::Invalid`], or [`Error::Compile`]
    /// per the underlying engine.
    fn compile(&self, bytes: &[u8]) -> Result<ModuleHandle, Error>;

    /// Enumerate the `(module, name, type)` imports declared by the
    /// module.
    fn module_imports(&self, m: ModuleHandle) -> Vec<(ImportKey, ExternalType)>;

    /// Enumerate the `(name, type)` exports declared by the module.
    fn module_exports(&self, m: ModuleHandle) -> Vec<(String, ExternalType)>;

    // -----------------------------------------------------------------
    // Resource release (WIT `resource-drop` semantics).
    //
    // Adapters implement these to reclaim the underlying table slot
    // and invalidate the handle. Default implementations are the
    // conservative "handle unknown" answer so an adapter that has
    // not yet wired up drops still compiles — that's a bug the
    // adapter must fix before shipping (see M2 wasmtime-core review
    // finding #2 in docs/milestones/m2-artifacts/wasmtime-review.md).
    // -----------------------------------------------------------------

    /// Release a module handle. Idempotent on success; subsequent uses
    /// of the same handle fail generation-check.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on a stale or unknown handle.
    fn release_module(&self, _m: ModuleHandle) -> Result<(), Error> {
        Err(Error::InvalidHandle)
    }

    /// Release an instance handle.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on a stale or unknown handle.
    fn release_instance(&self, _i: InstanceHandle) -> Result<(), Error> {
        Err(Error::InvalidHandle)
    }

    /// Release a function handle.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on a stale or unknown handle.
    fn release_func(&self, _f: FuncHandle) -> Result<(), Error> {
        Err(Error::InvalidHandle)
    }

    /// Release a memory handle.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on a stale or unknown handle.
    fn release_memory(&self, _m: MemoryHandle) -> Result<(), Error> {
        Err(Error::InvalidHandle)
    }

    /// Release a table handle.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on a stale or unknown handle.
    fn release_table(&self, _t: TableHandle) -> Result<(), Error> {
        Err(Error::InvalidHandle)
    }

    /// Release a global handle.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on a stale or unknown handle.
    fn release_global(&self, _g: GlobalHandle) -> Result<(), Error> {
        Err(Error::InvalidHandle)
    }

    /// Diagnostic hook: record a `(op, data0, data1)` tuple into the
    /// embedder's trace ring, if one is wired. Default is a no-op —
    /// most engines have no ring, and callers on the interpreter's
    /// hot path (`RuntimeInstance::call_export_core`) invoke this
    /// unconditionally so the guest-side embedder can pin phase
    /// boundaries into its Wall 28e diag stream. `op` is a
    /// module-agnostic small integer; the guest defines the taxonomy.
    fn diag_probe(&self, _op: u32, _data0: u64, _data1: u64) {}

    // -----------------------------------------------------------------
    // Instances.
    // -----------------------------------------------------------------

    /// Instantiate a module with the given imports. Runs the start
    /// function if present.
    ///
    /// # Errors
    ///
    /// [`Error::Unlinkable`] if imports do not match; [`Error::Uninstantiable`]
    /// if start traps or segment init fails; [`Error::Trap`] if a
    /// start function traps.
    fn instantiate(
        &self,
        m: ModuleHandle,
        imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error>;

    /// Look up an exported function by name. `Ok(None)` means the
    /// export exists but is not a function; adapters that want to be
    /// stricter may prefer to return an error.
    ///
    /// # Errors
    ///
    /// Adapter-defined; typically only for stale handles.
    fn instance_export_func(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<FuncHandle>, Error>;

    /// Look up an exported memory by name.
    ///
    /// # Errors
    ///
    /// Adapter-defined; typically only for stale handles.
    fn instance_export_memory(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<MemoryHandle>, Error>;

    /// Look up an exported table by name.
    ///
    /// # Errors
    ///
    /// Adapter-defined; typically only for stale handles.
    fn instance_export_table(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<TableHandle>, Error>;

    /// Look up an exported global by name.
    ///
    /// # Errors
    ///
    /// Adapter-defined; typically only for stale handles.
    fn instance_export_global(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<GlobalHandle>, Error>;

    // -----------------------------------------------------------------
    // Functions.
    // -----------------------------------------------------------------

    /// The signature of an exported function.
    fn func_type_of(&self, f: FuncHandle) -> FuncType;

    /// Reference / semantic call path. Every value crosses the host
    /// boundary individually. Hot paths are expected to be replaced
    /// by guest-generated adapters (Milestone 10) that call this only
    /// for uncommon shapes.
    ///
    /// # Errors
    ///
    /// [`Error::Trap`] if the callee traps; [`Error::InvalidHandle`]
    /// if `f` is stale.
    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error>;

    /// Synthesize a [`FuncHandle`] backed by a host-supplied Rust
    /// closure. The engine invokes the closure whenever guest code (or
    /// [`Self::call`]) reaches for the returned handle; the closure
    /// receives the args as core-Wasm [`Value`]s and returns the
    /// results in the same shape.
    ///
    /// This is the escape hatch behind the runtime's
    /// canon-lower ⇒ `HostCallback` bridge: the runtime hands the
    /// synthesized handle in through [`ExternBinding::CoreFunc`] when
    /// instantiating a core module whose imports include the lowered
    /// wire target, so the guest's `call_indirect` / direct call to
    /// that import lands back in the runtime's dispatcher closure with
    /// no per-call detour through the guest.
    ///
    /// The default implementation returns [`Error::UnsupportedFeature`]
    /// — adapters that need the bridge (currently the mock adapter and
    /// the wasmtime-core adapter) override; adapters that don't
    /// participate in the CM bridge (a hypothetical read-only
    /// introspection adapter) fall through cleanly.
    ///
    /// # Errors
    ///
    /// [`Error::UnsupportedFeature`] when the adapter doesn't
    /// implement the callback-backed func synthesis, or adapter-
    /// specific failure classes (e.g. store already borrowed).
    ///
    /// [`ExternBinding::CoreFunc`]: crate::extern_import::ExternBinding::CoreFunc
    fn create_host_func(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        Err(Error::UnsupportedFeature(String::from(
            "adapter does not implement create_host_func",
        )))
    }

    /// Widened variant of [`Self::create_host_func`] that yields a
    /// [`FuncHandle`] whose backing closure receives a borrow of the
    /// engine at dispatch time. See [`HostFuncCallbackExt`] for the
    /// full motivation — the summary is that memory-mode aggregate
    /// signatures (`string`, `list<T>`, or nested aggregates
    /// containing them) need to reach `memory_read` / `memory_write`
    /// / `call` (for `cabi_realloc`) from inside the callback, and
    /// the narrow [`HostFuncCallback`] surface has no engine handle.
    ///
    /// # Errors
    ///
    /// [`Error::UnsupportedFeature`] when the adapter has not been
    /// widened to implement the ext surface, or adapter-specific
    /// failure classes (e.g. store already borrowed).
    fn create_host_func_ext(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        Err(Error::UnsupportedFeature(String::from(
            "adapter does not implement create_host_func_ext",
        )))
    }

    /// Async-callback variant of [`Self::create_host_func`] — the
    /// [`FuncHandle`] returned here is the callable an async import
    /// with `opts.callback = Some(F)` lands as. The closure body
    /// receives the guest's args + a borrow of the engine, runs the
    /// underlying host dispatch, and invokes the resolved callback
    /// [`FuncHandle`] through `engine.call` before returning the
    /// async-import's own result tuple.
    ///
    /// The engine-side surface is identical to
    /// [`Self::create_host_func_ext`]; adapters typically implement
    /// this by delegating to the same trampoline machinery. The
    /// separate trait method exists so the runtime can distinguish
    /// "memory-mode aggregate" callbacks (ext) from "async completion"
    /// callbacks (async) at synthesis time and so an adapter that only
    /// wires one of the two variants surfaces a specific diagnostic
    /// rather than the generic "create_host_func" one.
    ///
    /// # Errors
    ///
    /// [`Error::UnsupportedFeature`] when the adapter has not been
    /// widened to implement the async surface, or adapter-specific
    /// failure classes (e.g. store already borrowed).
    fn create_host_func_async(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallbackAsync,
    ) -> Result<FuncHandle, Error> {
        Err(Error::UnsupportedFeature(String::from(
            "adapter does not implement create_host_func_async",
        )))
    }

    /// Suspending-callback mint — same callback shape as
    /// [`Self::create_host_func`], but the adapter is asked to route
    /// the mint through a suspender-carrying dispatch entry so a
    /// wasm frame reaching the callback body can yield across an
    /// eventual suspending host-call.
    ///
    /// Wall-27b two-tier dispatch. On JSPI-capable hosts (wasmos-
    /// browser JS), the returned func handle's callable is
    /// wrapped so the underlying CM dispatch export runs inside a
    /// `WebAssembly.promising` boundary; a wasm caller reaching the
    /// callback body can then suspend across an inner Suspending
    /// import. On adapters without a native suspend mechanism
    /// (wasmtime, Endive/JVM, WAMR core) the default here delegates
    /// to [`Self::create_host_func`] — the wasm frame doesn't yield
    /// in the first place on those hosts, so the sync path is
    /// equivalent.
    ///
    /// Used by trampoline synthesizers whose bodies reach
    /// `host-call` / `future.read` / `stream.read` — see
    /// `Runtime::mint_host_callback_handle_with_local` and
    /// `_memfull`. Sites whose bodies never yield (canon-resource
    /// trampolines) keep calling [`Self::create_host_func`].
    fn create_host_func_suspending(
        &self,
        ty: FuncType,
        callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        // Default: same as sync mint. Adapters that support a
        // suspender-carrying dispatch (JSPI, etc.) override this.
        self.create_host_func(ty, callback)
    }

    /// Widened counterpart of [`Self::create_host_func_suspending`] —
    /// same suspending-dispatch semantics, but the callback carries a
    /// `&dyn HostEngine` at dispatch time so a memory-mode
    /// trampoline (memfull-marshal path) can drive `memory_read` /
    /// `memory_write` / `cabi_realloc` from the closure body.
    ///
    /// Used by `Runtime::mint_host_callback_handle_memfull` when the
    /// classified trampoline body reaches a `host-call` /
    /// `future.read` / `stream.read` on the way to the concrete
    /// dispatch — e.g. the wasi:random/random shim whose flat sig
    /// carves a list<u8> retptr and whose downstream chain hits a
    /// Suspending-flagged host-call.
    fn create_host_func_ext_suspending(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        // Default: same as the sync ext mint. JSPI adapters override.
        self.create_host_func_ext(ty, callback)
    }

    // -----------------------------------------------------------------
    // Memory.
    // -----------------------------------------------------------------

    /// The memory's declared type.
    fn memory_type_of(&self, m: MemoryHandle) -> MemoryType;
    /// Current size in Wasm pages (64 KiB each).
    fn memory_size_pages(&self, m: MemoryHandle) -> u64;
    /// Grow the memory by `delta_pages` pages; returns previous size
    /// on success.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the engine refuses (e.g. maximum exceeded).
    fn memory_grow(&self, m: MemoryHandle, delta_pages: u64) -> Result<u64, Error>;

    /// Bulk-copy `length` bytes out of the memory starting at
    /// `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds ranges.
    fn memory_read(&self, m: MemoryHandle, offset: u64, length: u64) -> Result<Vec<u8>, Error>;

    /// Bulk-copy `bytes.len()` bytes into memory at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds ranges.
    fn memory_write(&self, m: MemoryHandle, offset: u64, bytes: &[u8]) -> Result<(), Error>;

    /// Read a `u8` at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_read_u8(&self, m: MemoryHandle, offset: u64) -> Result<u8, Error>;
    /// Read a little-endian `u16` at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_read_u16(&self, m: MemoryHandle, offset: u64) -> Result<u16, Error>;
    /// Read a little-endian `u32` at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_read_u32(&self, m: MemoryHandle, offset: u64) -> Result<u32, Error>;
    /// Read a little-endian `u64` at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_read_u64(&self, m: MemoryHandle, offset: u64) -> Result<u64, Error>;
    /// Read a little-endian IEEE-754 binary32 at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_read_f32(&self, m: MemoryHandle, offset: u64) -> Result<f32, Error>;
    /// Read a little-endian IEEE-754 binary64 at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_read_f64(&self, m: MemoryHandle, offset: u64) -> Result<f64, Error>;

    /// Write a `u8` at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_write_u8(&self, m: MemoryHandle, offset: u64, v: u8) -> Result<(), Error>;
    /// Write a little-endian `u16` at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_write_u16(&self, m: MemoryHandle, offset: u64, v: u16) -> Result<(), Error>;
    /// Write a little-endian `u32` at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_write_u32(&self, m: MemoryHandle, offset: u64, v: u32) -> Result<(), Error>;
    /// Write a little-endian `u64` at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_write_u64(&self, m: MemoryHandle, offset: u64, v: u64) -> Result<(), Error>;
    /// Write a little-endian IEEE-754 binary32 at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_write_f32(&self, m: MemoryHandle, offset: u64, v: f32) -> Result<(), Error>;
    /// Write a little-endian IEEE-754 binary64 at `offset`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on out-of-bounds.
    fn memory_write_f64(&self, m: MemoryHandle, offset: u64, v: f64) -> Result<(), Error>;

    // -----------------------------------------------------------------
    // Tables.
    // -----------------------------------------------------------------

    /// The table's declared type.
    fn table_type_of(&self, t: TableHandle) -> TableType;
    /// Current number of elements.
    fn table_size(&self, t: TableHandle) -> u32;
    /// Grow the table by `delta` slots, initialised to `init`.
    /// Returns the previous size on success.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the engine refuses (e.g. maximum exceeded).
    fn table_grow(&self, t: TableHandle, delta: u32, init: Value) -> Result<u32, Error>;
    /// Read the element at `index`.
    ///
    /// # Errors
    ///
    /// [`Error::Trap`] with [`crate::error::TrapCode::TableOutOfBounds`]
    /// or [`Error::Io`] on out-of-bounds, per adapter policy.
    fn table_get(&self, t: TableHandle, index: u32) -> Result<Value, Error>;
    /// Write `v` to the element at `index`.
    ///
    /// # Errors
    ///
    /// [`Error::Trap`] with [`crate::error::TrapCode::TableOutOfBounds`]
    /// or [`Error::Io`] on out-of-bounds, per adapter policy.
    fn table_set(&self, t: TableHandle, index: u32, v: Value) -> Result<(), Error>;

    // -----------------------------------------------------------------
    // Globals.
    // -----------------------------------------------------------------

    /// The global's declared type.
    fn global_type_of(&self, g: GlobalHandle) -> GlobalType;
    /// Read the global's current value.
    fn global_get(&self, g: GlobalHandle) -> Value;
    /// Write `v` to the global. Adapters enforce the mutable-flag
    /// themselves — writing to an immutable global surfaces as an
    /// error, not a silent no-op.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] on attempted write to an immutable global.
    fn global_set(&self, g: GlobalHandle, v: Value) -> Result<(), Error>;
}

// NOTE (deferred): the WIT interface also declares a `guest-dispatch`
// resource with a constructor `(dispatcher-instance, export-name)` for
// wiring up the host → guest callback path. We deliberately do not
// place that on `HostEngine`: it is an adapter-session state object,
// not a per-call operation. Adapter crates carry their own
// `install_guest_dispatch` on top of their concrete engine type; the
// wasmcm-runtime will pull it in via a small companion trait once
// there is a real callsite (Milestone 3 / dispatcher wiring). Keeping
// it off the trait now avoids baking a shape we may want to change
// once the runtime side exists.
