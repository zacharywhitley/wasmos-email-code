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

use wasmcm_host_api::engine::{HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
use wasmcm_host_api::{
    EngineCapabilities, Error, ExternImport, ExternalType, FuncHandle, FuncKind, FuncType,
    GlobalHandle, GlobalKind, GlobalType, HandleTable, HostEngine, ImportKey, InstanceHandle,
    InstanceKind, MemoryHandle, MemoryKind, MemoryType, ModuleHandle, ModuleKind, TableHandle,
    TableKind, TableType, TrapCode, ValType, Value,
};

pub mod dispatcher;
pub mod ffi;
pub mod resources;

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

// ---------------------------------------------------------------------------
// Blocker-2: guest → host callback trampoline
// ---------------------------------------------------------------------------

/// Thread-local pointer to the currently-dispatching `WamrEngine`.
///
/// WAMR's native-symbol trampoline is a plain `extern "C" fn`; it can
/// carry per-call state through the `NativeSymbol.attachment` field
/// (used here for the callback-table slot id) but has no natural
/// slot for the engine itself.  `HostEngine::call` writes a raw
/// pointer here before invoking `wasm_runtime_call_wasm` and clears
/// it after; the trampoline reads it to reach the callback table.
///
/// Single-threaded posture: WAMR's process-global runtime handles
/// its own thread-affinity via `wasm_runtime_init_thread_env`; each
/// OS thread that dispatches through the trampoline reads its own
/// TLS slot.  Nesting is supported by save-and-restore in `call`.
#[cfg(feature = "wamr")]
thread_local! {
    static ENGINE_TLS: core::cell::Cell<*const WamrEngine> =
        const { core::cell::Cell::new(core::ptr::null()) };
}

/// The shared native-symbol trampoline registered for every
/// `create_host_func`-minted callback.
///
/// Signature matches `wasm_runtime_register_natives_raw`'s expected
/// shape: `void(wasm_exec_env_t, uint64* args)` where `args` doubles
/// as both the argument buffer (per WAMR's cell convention: i32/f32
/// in one u64 slot, i64/f64 in one u64 slot) AND the return-value
/// buffer written back to `args[0]`.
///
/// SAFETY: called by WAMR through a registered native import at
/// guest-call time.  Reads:
/// * `wasm_runtime_get_function_attachment(exec_env)` for the
///   callback-table slot id (as a `*mut c_void` cast from usize),
/// * `ENGINE_TLS` for the engine that owns the callback table.
/// Both invariants are established by `HostEngine::call` before
/// entering `wasm_runtime_call_wasm`; if either is missing the
/// trampoline raises a WAMR exception rather than dereferencing
/// null.
#[cfg(feature = "wamr")]
#[allow(unsafe_code)]
extern "C" fn wamr_dispatch_trampoline(
    exec_env: wamr_sys::wasm_exec_env_t,
    args: *mut u64,
) {
    // Recover the slot id from the attachment.
    let slot_ptr = unsafe { wamr_sys::wasm_runtime_get_function_attachment(exec_env) };
    let slot = slot_ptr as usize;

    // Recover the engine pointer from thread-local state.
    let engine_ptr = ENGINE_TLS.with(|e| e.get());
    if engine_ptr.is_null() {
        set_wamr_exception(exec_env, "wamr_dispatch_trampoline: ENGINE_TLS is null");
        return;
    }
    // SAFETY: pointer was written by an outer `HostEngine::call` on
    // the same thread and is cleared only after that call returns;
    // the engine outlives the guest-call frame that invoked it.
    let engine: &WamrEngine = unsafe { &*engine_ptr };

    // Fetch the callback entry — we need its FuncType to decode args.
    let entry = match engine.callback_table.get(slot) {
        Ok(e) => e,
        Err(_) => {
            set_wamr_exception(
                exec_env,
                "wamr_dispatch_trampoline: callback slot empty or out of range",
            );
            return;
        }
    };
    let ty = entry.func_type().clone();

    // Decode params from `args` per WAMR's raw ABI: every param
    // takes exactly one u64 slot (i32/f32 zero-extended into the
    // low 32 bits; i64/f64 fills the whole u64; funcref = u32 index
    // in low bits; externref = uintptr_t opaque pointer).
    let mut host_args: Vec<Value> = Vec::with_capacity(ty.params.len());
    for (i, p) in ty.params.iter().enumerate() {
        // SAFETY: `args` is a u64 buffer with at least `params.len()`
        // slots plus space for the return; WAMR sizes it accordingly
        // per `wasm_runtime_register_natives_raw`'s contract.
        let raw = unsafe { *args.add(i) };
        let v = match p {
            ValType::I32 => Value::I32(raw as u32 as i32),
            ValType::I64 => Value::I64(raw as i64),
            ValType::F32 => Value::F32(f32::from_bits(raw as u32)),
            ValType::F64 => Value::F64(f64::from_bits(raw)),
            // FuncRef at the raw-natives boundary is a u32 table
            // index (WAMR treats funcref as VALUE_TYPE_I32 in the
            // non-GC config).  Reconstructing a FuncHandle requires
            // knowing which of the guest's tables the index refers
            // to — the raw-natives ABI carries no such context — so
            // we surface it as a null-typed FuncRef placeholder.
            // Callbacks that need to invoke the referenced funcref
            // must arrange for the guest to pass its table handle
            // separately (as an i32 param they can look up via
            // `HostEngine::instance_export_table` + `table_get`).
            ValType::FuncRef => Value::FuncRef(None),
            // ExternRef at the raw-natives boundary is an opaque
            // native pointer (WAMR calls `wasm_externref_ref2obj`
            // before invoking us).  Wrap it as an opaque u64 slot
            // so it round-trips symmetrically through the return
            // path — the host closure sees the same pointer WAMR
            // has associated with the guest's externref.
            ValType::ExternRef => {
                if raw == 0 {
                    Value::ExternRef(None)
                } else {
                    Value::ExternRef(Some(raw))
                }
            }
            ValType::V128 => {
                // wamr_sig_letter rejects V128 at register-natives time,
                // so the trampoline should never receive one — but keep
                // a defense-in-depth arm rather than an unreachable!().
                set_wamr_exception(
                    exec_env,
                    "wamr_dispatch_trampoline: v128 params unsupported (WAMR gap)",
                );
                return;
            }
        };
        host_args.push(v);
    }

    // Dispatch through the callback table (with a per-call
    // caller-mediated engine view for Ext / Async closures per ADR-015
    // D-3).  The Narrow arm doesn't take a &dyn HostEngine at all — the
    // dispatch fn only invokes it — so `caller_view` is unused for that
    // path.  Constructing it unconditionally keeps the code
    // discriminator-free.
    let caller_view = WamrCallerEngine { exec_env, engine };
    // If the slot holds a DispatcherId variant, route through the
    // engine's `dispatcher_callback_map` directly — CallbackTable::dispatch
    // has no access to the outer engine's registry and would refuse.
    // See ADR-013 Blocker 2's dispatcher-callback pattern for why the
    // indirection lives on the engine, not the callback table.
    let result = if let Some(callback_id) = entry.dispatcher_id() {
        match engine.dispatcher_callback(callback_id) {
            Some(cb) => cb(&host_args),
            None => Err(wasmcm_host_api::Error::UnsupportedFeature(format!(
                "ExternBinding::Func import fired for callback_id = {callback_id}, but no \
                 host closure is registered.  Call \
                 `WamrEngine::register_dispatcher_callback({callback_id}, cb)` before \
                 `instantiate`."
            ))),
        }
    } else {
        engine.callback_table.dispatch(slot, &caller_view, &host_args)
    };
    let results = match result {
        Ok(v) => v,
        Err(e) => {
            set_wamr_exception(
                exec_env,
                &format!("wamr_dispatch_trampoline: callback returned err: {e:?}"),
            );
            return;
        }
    };

    // Encode return value into `args[0]` per raw ABI.  Void returns
    // touch nothing.
    if let Some(rv) = results.first() {
        // SAFETY: same bounds guarantee as above — the buffer has
        // slots for the largest of (params, results).
        let raw = match rv {
            Value::I32(x) => u64::from(*x as u32),
            Value::I64(x) => *x as u64,
            Value::F32(x) => u64::from(x.to_bits()),
            Value::F64(x) => x.to_bits(),
            // FuncRef result: return the u32 index in the low 32
            // bits.  Value::FuncRef holds an Option<FuncHandle> but
            // WAMR can only accept a u32 index at this boundary — a
            // Some(FuncHandle) that maps to a WAMR-side function
            // would need to be re-projected as an index in the
            // guest's funcref namespace, which the raw-natives ABI
            // can't do.  Callbacks that need to return a live funcref
            // to the guest have to arrange the same round-trip via a
            // side-table export the same way params do.  Null =>
            // WAMR's null funcref (index 0xFFFFFFFF per WAMR conv).
            Value::FuncRef(None) => u64::from(u32::MAX),
            Value::FuncRef(Some(_)) => {
                set_wamr_exception(
                    exec_env,
                    "wamr_dispatch_trampoline: FuncRef(Some(handle)) return \
                     requires a guest-side table index; the raw-natives ABI \
                     has no channel to reproject a host FuncHandle back to \
                     a guest funcref namespace.  Return via a side table.",
                );
                return;
            }
            // ExternRef result: pass the opaque u64 through.  WAMR
            // calls `wasm_externref_obj2ref` on the way out to convert
            // back to a u32 index the guest can hold.  Null convention
            // is asymmetric: on the way IN WAMR's `ref2obj(NULL_REF)`
            // hands us `extern_obj = NULL` (raw == 0), but on the way
            // OUT `obj2ref(NULL)` allocates a FRESH non-null externref
            // for the null pointer — the only value it recognises as
            // "return null" is `(uintptr_t)-1` (see
            // common/wasm_runtime_common.c::wasm_externref_obj2ref).
            // We honour that convention: None → u64::MAX so the guest
            // sees ref.null extern round-trip cleanly.
            Value::ExternRef(None) => u64::MAX,
            Value::ExternRef(Some(id)) => *id,
            Value::V128(_) => {
                set_wamr_exception(
                    exec_env,
                    "wamr_dispatch_trampoline: v128 return unsupported (WAMR gap)",
                );
                return;
            }
        };
        unsafe {
            *args = raw;
        }
    }
}

// ---------------------------------------------------------------------------
// WamrCallerEngine — ADR-015 D-3 per-call caller-mediated HostEngine view
//
// Constructed inside `wamr_dispatch_trampoline` and handed to `HostFuncCallback
// {Ext, Async}` closures as their `&dyn HostEngine` arg.  Backed by the
// specific `wasm_exec_env_t` for the in-flight guest call plus a borrow of
// the outer engine (for handle-table lookups).  Trait methods that need the
// per-call module_inst (memory ops) route through the exec_env; methods that
// need engine-scoped state (compile / instantiate / create_host_func /
// callback dispatch) delegate to the outer engine.
//
// This is the WAMR analogue of `adapters/wasmtime-core::WasmtimeCallerEngine`.
// Flipping `EngineCapabilities::caller_mediated_call = true` on WAMR
// requires this view to exist so the ADR-015 async-callback trampoline in
// `wasmcm-runtime` (which enforces the bit) will bind against the WAMR
// backend rather than refuse.
// ---------------------------------------------------------------------------

/// Per-call caller-mediated `HostEngine` view for the WAMR backend.
///
/// Memory ops resolve the module_inst from the trampoline's
/// `wasm_exec_env_t` — that's the whole point of a caller-mediated
/// view (see ADR-015 D-3 for what this bit means).  Handle-table
/// lookups + callback dispatch delegate to the outer [`WamrEngine`]
/// since they operate on engine-scoped state.
///
/// Advertises `caller_mediated_call: true` in
/// [`Self::engine_capabilities`] — the outer engine advertises
/// `false` because guest→host trampoline calls that reach for a
/// widened surface only work through this view.
#[cfg(feature = "wamr")]
struct WamrCallerEngine<'e> {
    exec_env: wamr_sys::wasm_exec_env_t,
    engine: &'e WamrEngine,
}

#[cfg(feature = "wamr")]
impl WamrCallerEngine<'_> {
    /// Get the `wasm_module_inst_t` for the in-flight callback.  Used
    /// by memory ops that need the specific instance the guest is
    /// running in.
    #[allow(unsafe_code)]
    fn module_inst(&self) -> wamr_sys::wasm_module_inst_t {
        // SAFETY: `exec_env` is live for the trampoline body's entire
        // scope; the module_inst pointer WAMR returns is owned by the
        // module instance that outlives the exec_env's scope.
        unsafe { wamr_sys::wasm_runtime_get_module_inst(self.exec_env) }
    }

    /// Shared refusal diagnostic for methods that aren't reachable
    /// through the caller view.
    fn unsupported(method: &'static str) -> Error {
        Error::UnsupportedFeature(format!(
            "wasmcm-cm-host-wamr: HostEngine::{method} is not reachable through the \
             per-call caller-mediated view (WamrCallerEngine); use the outer WamrEngine \
             for engine-scoped operations"
        ))
    }
}

#[cfg(feature = "wamr")]
impl HostEngine for WamrCallerEngine<'_> {
    // ---- Introspection --------------------------------------------------

    fn engine_capabilities(&self) -> EngineCapabilities {
        // Mirror the outer engine but flip caller_mediated_call — this
        // view IS the caller-mediated surface.
        let mut caps = self.engine.engine_capabilities();
        caps.caller_mediated_call = true;
        caps
    }

    // ---- Modules (unreachable through this view) ------------------------

    fn compile(&self, _bytes: &[u8]) -> Result<ModuleHandle, Error> {
        Err(Self::unsupported("compile"))
    }
    fn module_imports(&self, _m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        Vec::new()
    }
    fn module_exports(&self, _m: ModuleHandle) -> Vec<(String, ExternalType)> {
        Vec::new()
    }

    // ---- Instances (unreachable through this view) ----------------------

    fn instantiate(
        &self,
        _m: ModuleHandle,
        _imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        Err(Self::unsupported("instantiate"))
    }
    fn instance_export_func(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        Err(Self::unsupported("instance_export_func"))
    }
    fn instance_export_memory(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        Err(Self::unsupported("instance_export_memory"))
    }
    fn instance_export_table(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        Err(Self::unsupported("instance_export_table"))
    }
    fn instance_export_global(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        Err(Self::unsupported("instance_export_global"))
    }

    // ---- Functions ------------------------------------------------------

    fn func_type_of(&self, f: FuncHandle) -> FuncType {
        // Delegate to the outer engine — FuncHandle is resolved via
        // engine handle tables.
        self.engine.func_type_of(f)
    }

    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        // Delegate to the outer engine.  For Sdk-arm handles the outer
        // engine's `call` publishes engine-TLS + drives
        // `wasm_runtime_call_wasm` on the parent instance's exec_env
        // singleton — that reuses this trampoline's WAMR runtime state
        // safely because WAMR handles nested calls on the same
        // exec_env.  For Callback-arm handles it dispatches through
        // the callback table; the nested callback receives its OWN
        // WamrCallerEngine view with its OWN exec_env from the fresh
        // trampoline frame.
        self.engine.call(f, args)
    }

    fn create_host_func(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        Err(Self::unsupported("create_host_func"))
    }
    fn create_host_func_ext(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        Err(Self::unsupported("create_host_func_ext"))
    }
    fn create_host_func_async(
        &self,
        _ty: FuncType,
        _callback: HostFuncCallbackAsync,
    ) -> Result<FuncHandle, Error> {
        Err(Self::unsupported("create_host_func_async"))
    }

    // ---- Memory ---------------------------------------------------------
    //
    // These take the in-flight module_inst from the exec_env, not from
    // an engine-side handle-table row.  That's the whole point of a
    // caller-mediated view — the callback body can read/write the
    // memory of the guest that just called it without having to look
    // up an InstanceHandle first.

    fn memory_type_of(&self, _m: MemoryHandle) -> MemoryType {
        // WAMR's memory-type surface is still not wired even on the
        // outer engine — hand back the same placeholder.
        MemoryType {
            min_pages: 0,
            max_pages: None,
            shared: false,
            is64: false,
        }
    }

    fn memory_size_pages(&self, _m: MemoryHandle) -> u64 {
        ffi::memory_size_pages(self.module_inst()).unwrap_or(0)
    }

    fn memory_grow(&self, _m: MemoryHandle, _delta_pages: u64) -> Result<u64, Error> {
        Err(Self::unsupported("memory_grow"))
    }

    fn memory_read(&self, _m: MemoryHandle, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        ffi::memory_read(self.module_inst(), offset, length).map_err(ffi_to_engine_err)
    }
    fn memory_write(&self, _m: MemoryHandle, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        ffi::memory_write(self.module_inst(), offset, bytes).map_err(ffi_to_engine_err)
    }

    fn memory_read_u8(&self, m: MemoryHandle, offset: u64) -> Result<u8, Error> {
        Ok(self.memory_read(m, offset, 1)?[0])
    }
    fn memory_read_u16(&self, m: MemoryHandle, offset: u64) -> Result<u16, Error> {
        let b = self.memory_read(m, offset, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn memory_read_u32(&self, m: MemoryHandle, offset: u64) -> Result<u32, Error> {
        let b = self.memory_read(m, offset, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn memory_read_u64(&self, m: MemoryHandle, offset: u64) -> Result<u64, Error> {
        let b = self.memory_read(m, offset, 8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
    fn memory_read_f32(&self, m: MemoryHandle, offset: u64) -> Result<f32, Error> {
        Ok(f32::from_bits(self.memory_read_u32(m, offset)?))
    }
    fn memory_read_f64(&self, m: MemoryHandle, offset: u64) -> Result<f64, Error> {
        Ok(f64::from_bits(self.memory_read_u64(m, offset)?))
    }

    fn memory_write_u8(&self, m: MemoryHandle, offset: u64, v: u8) -> Result<(), Error> {
        self.memory_write(m, offset, &[v])
    }
    fn memory_write_u16(&self, m: MemoryHandle, offset: u64, v: u16) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_u32(&self, m: MemoryHandle, offset: u64, v: u32) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_u64(&self, m: MemoryHandle, offset: u64, v: u64) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_f32(&self, m: MemoryHandle, offset: u64, v: f32) -> Result<(), Error> {
        self.memory_write_u32(m, offset, v.to_bits())
    }
    fn memory_write_f64(&self, m: MemoryHandle, offset: u64, v: f64) -> Result<(), Error> {
        self.memory_write_u64(m, offset, v.to_bits())
    }

    // ---- Tables + Globals (delegate to outer engine) --------------------

    fn table_type_of(&self, t: TableHandle) -> TableType {
        self.engine.table_type_of(t)
    }
    fn table_size(&self, t: TableHandle) -> u32 {
        self.engine.table_size(t)
    }
    fn table_grow(&self, t: TableHandle, delta: u32, init: Value) -> Result<u32, Error> {
        self.engine.table_grow(t, delta, init)
    }
    fn table_get(&self, t: TableHandle, index: u32) -> Result<Value, Error> {
        self.engine.table_get(t, index)
    }
    fn table_set(&self, t: TableHandle, index: u32, v: Value) -> Result<(), Error> {
        self.engine.table_set(t, index, v)
    }

    fn global_type_of(&self, g: GlobalHandle) -> GlobalType {
        self.engine.global_type_of(g)
    }
    fn global_get(&self, g: GlobalHandle) -> Value {
        self.engine.global_get(g)
    }
    fn global_set(&self, g: GlobalHandle, v: Value) -> Result<(), Error> {
        self.engine.global_set(g, v)
    }

    // ---- Resource release (delegate — reclaim on the shared tables) -----

    fn release_module(&self, m: ModuleHandle) -> Result<(), Error> {
        self.engine.release_module(m)
    }
    fn release_instance(&self, i: InstanceHandle) -> Result<(), Error> {
        self.engine.release_instance(i)
    }
    fn release_func(&self, f: FuncHandle) -> Result<(), Error> {
        self.engine.release_func(f)
    }
    fn release_memory(&self, m: MemoryHandle) -> Result<(), Error> {
        self.engine.release_memory(m)
    }
    fn release_table(&self, t: TableHandle) -> Result<(), Error> {
        self.engine.release_table(t)
    }
    fn release_global(&self, g: GlobalHandle) -> Result<(), Error> {
        self.engine.release_global(g)
    }
}

/// Set a WAMR exception on the module instance associated with
/// `exec_env`.  The trampoline uses this instead of panicking so a
/// guest-side failure surfaces as a normal wasm trap the host can
/// observe via `wasm_runtime_get_exception`.
#[cfg(feature = "wamr")]
#[allow(unsafe_code)]
fn set_wamr_exception(exec_env: wamr_sys::wasm_exec_env_t, msg: &str) {
    // SAFETY: raw C API; module_inst is looked up from exec_env.
    let module_inst = unsafe { wamr_sys::wasm_runtime_get_module_inst(exec_env) };
    if module_inst.is_null() {
        return;
    }
    if let Ok(c) = std::ffi::CString::new(msg) {
        unsafe {
            wamr_sys::wasm_runtime_set_exception(module_inst, c.as_ptr());
        }
    }
}

/// Derive WAMR's function-signature string from an ADR-014 [`FuncType`].
///
/// WAMR letters: `i`=i32, `I`=i64, `f`=f32, `F`=f64.  V128 / funcref /
/// externref are refused — the trampoline's arg-decode path refuses
/// them too, so the pair stays consistent.  Format: `(<params>)<result>`.
///
/// Returned as a `CString` because WAMR's `NativeSymbol.signature` is
/// `*const c_char` and the C-string bytes must outlive every call
/// through the registered native (leaked to a `&'static` in the
/// registration path).
#[cfg(feature = "wamr")]
fn wamr_signature_of(ty: &FuncType) -> Result<std::ffi::CString, Error> {
    let mut s = String::with_capacity(2 + ty.params.len() + ty.results.len());
    s.push('(');
    for p in &ty.params {
        s.push(wamr_sig_letter(*p)?);
    }
    s.push(')');
    for r in &ty.results {
        s.push(wamr_sig_letter(*r)?);
    }
    std::ffi::CString::new(s).map_err(|e| {
        Error::Invalid(format!(
            "wamr_signature_of: CString conversion failed: {e}"
        ))
    })
}

/// Convert `ffi::reflection::ValKind` (wamr-side) to ADR-014 `ValType`.
///
/// Used by `HostEngine::func_type_of` to translate the raw
/// `wasm_valkind_t` bytes wamr-sys hands back into the trait-facing
/// value types.  Mirrors the `decode_valkind` inline in
/// `ffi::reflection` but on the outer type surface.
#[cfg(feature = "wamr")]
fn valkind_to_valtype(k: ffi::reflection::ValKind) -> ValType {
    match k {
        ffi::reflection::ValKind::I32 => ValType::I32,
        ffi::reflection::ValKind::I64 => ValType::I64,
        ffi::reflection::ValKind::F32 => ValType::F32,
        ffi::reflection::ValKind::F64 => ValType::F64,
        ffi::reflection::ValKind::V128 => ValType::V128,
        ffi::reflection::ValKind::Funcref => ValType::FuncRef,
        ffi::reflection::ValKind::Externref => ValType::ExternRef,
    }
}

#[cfg(feature = "wamr")]
fn wamr_sig_letter(vt: ValType) -> Result<char, Error> {
    // Letters are validated at register-natives time by WAMR's
    // `check_symbol_signature` (common/wasm_native.c).  Under WAMR's
    // default `WASM_ENABLE_GC == 0 && WASM_ENABLE_REF_TYPES != 0`
    // configuration:
    //   * `i` accepts VALUE_TYPE_I32 and (for funcref-as-i32) FUNCREF,
    //   * `I` accepts VALUE_TYPE_I64,
    //   * `f` accepts VALUE_TYPE_F32,
    //   * `F` accepts VALUE_TYPE_F64,
    //   * `r` accepts VALUE_TYPE_EXTERNREF only,
    //   * V128 has NO signature letter — `check_symbol_signature`
    //     contains a `/* TODO: a v128 parameter */` line and rejects
    //     everything else that reaches the default arm.
    Ok(match vt {
        ValType::I32 => 'i',
        ValType::I64 => 'I',
        ValType::F32 => 'f',
        ValType::F64 => 'F',
        // WAMR's raw-natives ABI treats funcref as VALUE_TYPE_I32 in
        // the non-GC configuration — the funcref value at the boundary
        // is a u32 index into the guest's funcref namespace.  Passing
        // `'i'` here matches WAMR's `check_symbol_signature`
        // (VALUE_TYPE_FUNCREF grouped with VALUE_TYPE_I32 under
        // WASM_ENABLE_GC == 0 && WASM_ENABLE_REF_TYPES != 0).  The
        // trampoline surfaces the u32 as a placeholder
        // Value::FuncRef(None) since reconstructing a FuncHandle
        // requires knowing which table the index refers to and no
        // such context flows through the raw-natives ABI.
        ValType::FuncRef => 'i',
        // Externref maps to WAMR's `'r'` letter.  At the raw-natives
        // boundary WAMR converts the u32 externref index into an
        // opaque uintptr_t object pointer before invoking the native
        // (see `wasm_runtime_common.c::wasm_runtime_invoke_native_raw`
        // — `wasm_externref_ref2obj` on the way in,
        // `wasm_externref_obj2ref` on the way out).  We surface the
        // pointer as an opaque u64 via Value::ExternRef(Some(ptr)) so
        // it round-trips symmetrically.
        ValType::ExternRef => 'r',
        // v128 is genuinely unwireable through the raw-natives ABI
        // because WAMR's check_symbol_signature has no letter for it
        // yet.  Adding one requires an upstream contribution to
        // `bytecodealliance/wasm-micro-runtime` — see the WAMR-GAP
        // classification in ffi::upstream_status::V128_NATIVE_SYMBOL.
        ValType::V128 => {
            return Err(unsupported(
                "WAMR native-symbol signature has no letter for v128 \
                 (common/wasm_native.c::check_symbol_signature marks it TODO); \
                 v128 params / results across guest→host callbacks require \
                 an upstream contribution to wasm-micro-runtime. See \
                 ffi::upstream_status::V128_NATIVE_SYMBOL.",
            ));
        }
    })
}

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
// HostEngine impl.
//
// Method bodies fall into one of three shapes:
//   * **Covered by wamr-rust-sdk** — real body under `--features wamr`;
//     returns `UnsupportedFeature` under default.
//   * **ADR-013 Blocker 1 (missing SDK surface)** — returns
//     `UnsupportedFeature` with a diagnostic naming the specific C
//     symbol, in both builds.
//   * **Legitimately unsupported** — funcref/externref crossing the
//     boundary; table-grow/get/set; create_host_func (Blocker-2
//     follow-up).
// ---------------------------------------------------------------------------

impl HostEngine for WamrEngine {
    // -------------------- Introspection --------------------

    fn engine_capabilities(&self) -> EngineCapabilities {
        // WAMR interpreter default feature set. `simd` / `gc` /
        // `memory64` / `tail-call` all flip on with the JIT + explicit
        // build flags — reported false for the safe (interp) minimum.
        EngineCapabilities {
            multi_value: true,
            reference_types: true,
            bulk_memory: true,
            multi_memory: false,
            memory64: false,
            function_references: false,
            gc: false,
            exceptions: false,
            threads: false,
            simd: false,
            tail_call: false,
            // ADR-015 D-3: `wamr_dispatch_trampoline` builds a
            // per-call `WamrCallerEngine` and passes it as the
            // `&dyn HostEngine` arg to `HostFuncCallback{Ext, Async}`
            // closures.  That view backs its memory ops via the
            // in-flight `wasm_exec_env_t` and delegates engine-scoped
            // ops to this outer engine.  The runtime's async-callback
            // trampoline in `wasmcm-runtime` (INV-3) will bind against
            // WAMR now that this bit is `true`.
            caller_mediated_call: true,
            // ADR-016: WAMR's C embedder API has no host-side table
            // grow / set (maintainer-declined, see
            // docs/wamr-table-mutation-upstream-gap.md).  The trait
            // methods fall back to the ADR-016 proxy-export convention
            // when the guest cooperates; a `false` here is the
            // conservative global claim (per-instance the trait method
            // can still succeed if proxies are present).
            host_side_table_mutation: false,
        }
    }

    // -------------------- Modules --------------------

    #[cfg(feature = "wamr")]
    fn compile(&self, bytes: &[u8]) -> Result<ModuleHandle, Error> {
        resources::ensure_thread_env();
        let rt = resources::wamr_runtime().map_err(compile_err)?;
        // v1.0.0 SDK: `Module::from_buf(&Runtime, buf, name)` — the
        // Module type is not lifetime-parameterised (SDK holds the
        // runtime as a raw wamr-sys handle internally); the returned
        // `Module` is `Send + Sync`-compatible via `unsafe impl` on
        // `WamrModule` above.
        let module =
            wamr_rust_sdk::module::Module::from_buf(rt, bytes, "core-module")
                .map_err(|e| compile_err(format!("{e:?}")))?;
        Ok(self
            .tables
            .borrow_mut()
            .modules
            .insert(WamrModule {
                inner: module,
                bytes: bytes.to_vec(),
            }))
    }

    #[cfg(not(feature = "wamr"))]
    fn compile(&self, _bytes: &[u8]) -> Result<ModuleHandle, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; compile requires the WAMR SDK. \
             Enable the `wamr` feature and rebuild.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn module_imports(&self, m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        let tables = self.tables.borrow();
        let Ok(module) = tables.modules.get(m) else {
            return Vec::new();
        };
        let module_ptr = module.inner.get_inner_module();
        let Ok(items) = ffi::reflection::module_imports(module_ptr) else {
            return Vec::new();
        };
        items
            .into_iter()
            .map(|it| {
                let key = ImportKey {
                    module: it.module_name,
                    name: it.name,
                };
                (key, kind_to_external_type(it.kind))
            })
            .collect()
    }

    #[cfg(not(feature = "wamr"))]
    fn module_imports(&self, _m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        // Default build: no WAMR C sources linked; enumeration returns
        // an empty list. Under `--features wamr` this is wired to
        // `ffi::reflection::module_imports`.
        Vec::new()
    }

    #[cfg(feature = "wamr")]
    fn module_exports(&self, m: ModuleHandle) -> Vec<(String, ExternalType)> {
        let tables = self.tables.borrow();
        let Ok(module) = tables.modules.get(m) else {
            return Vec::new();
        };
        let module_ptr = module.inner.get_inner_module();
        let Ok(items) = ffi::reflection::module_exports(module_ptr) else {
            return Vec::new();
        };
        items
            .into_iter()
            .map(|it| (it.name, kind_to_external_type(it.kind)))
            .collect()
    }

    #[cfg(not(feature = "wamr"))]
    fn module_exports(&self, _m: ModuleHandle) -> Vec<(String, ExternalType)> {
        Vec::new()
    }

    // -------------------- Resource release --------------------
    //
    // Override the trait's default `Err(InvalidHandle)` impls so
    // handles are actually reclaimed. Each is a one-liner over the
    // corresponding `HandleTable::remove`.

    fn release_module(&self, m: ModuleHandle) -> Result<(), Error> {
        self.tables.borrow_mut().modules.remove(m).map(|_| ())
    }

    fn release_instance(&self, i: InstanceHandle) -> Result<(), Error> {
        self.tables.borrow_mut().instances.remove(i).map(|_| ())
    }

    fn release_func(&self, f: FuncHandle) -> Result<(), Error> {
        // Reclaim the funcs-table slot AND, if this was a callback-
        // backed synthesized func, release its pool slot + clear its
        // callback-table entry. Pool release is best-effort: a
        // poisoned lock leaves the slot dead but the outer remove has
        // already succeeded and the FuncHandle is invalidated.
        let removed = self.tables.borrow_mut().funcs.remove(f)?;
        match removed {
            WamrFunctionRef::Callback { slot } => {
                let slot_usize = slot as usize;
                let _ = self.callback_table.take(slot_usize);
                let _ = self.dispatcher_pool.release(slot_usize);
            }
            #[cfg(feature = "wamr")]
            WamrFunctionRef::Sdk { .. } => {
                // SDK-owned resources drop themselves as `removed`
                // goes out of scope.
            }
        }
        Ok(())
    }

    fn release_memory(&self, m: MemoryHandle) -> Result<(), Error> {
        self.tables.borrow_mut().memories.remove(m).map(|_| ())
    }

    fn release_table(&self, t: TableHandle) -> Result<(), Error> {
        self.tables.borrow_mut().tables.remove(t).map(|_| ())
    }

    fn release_global(&self, g: GlobalHandle) -> Result<(), Error> {
        self.tables.borrow_mut().globals.remove(g).map(|_| ())
    }

    // -------------------- Instances --------------------

    #[cfg(feature = "wamr")]
    fn instantiate(
        &self,
        m: ModuleHandle,
        imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        use wasmcm_host_api::ExternBinding;

        // `ExternBinding::Func` (dispatcher-callback pattern) — for
        // each such import, reserve a pool slot + install a
        // `CallbackEntry::DispatcherId { ty, callback_id }` so the
        // trampoline body can route through `dispatcher_callback_map`
        // at guest-call time.  The registered NativeSymbol treats
        // dispatcher-indirected slots the same as CoreFunc-backed
        // slots at the WAMR C boundary; the discriminator only
        // matters inside the trampoline.  Callers must have
        // registered the closure via
        // `WamrEngine::register_dispatcher_callback(callback_id, cb)`
        // before instantiate (or before the guest invokes the
        // import — whichever comes first).
        let mut dispatcher_bindings: Vec<(ImportKey, u64, usize)> = Vec::new();
        for imp in imports {
            if let ExternBinding::Func(fb) = &imp.binding {
                let slot = self.dispatcher_pool.reserve(fb.callback_id).map_err(|e| {
                    Error::UnsupportedFeature(format!(
                        "wasmcm-cm-host-wamr: ExternBinding::Func slot reserve failed: {e}"
                    ))
                })?;
                self.callback_table.install(
                    slot,
                    CallbackEntry::DispatcherId {
                        ty: fb.ty.clone(),
                        callback_id: fb.callback_id,
                    },
                )?;
                dispatcher_bindings.push((imp.key.clone(), fb.callback_id, slot));
            }
        }

        // Blocker-2 wiring: register a WAMR native symbol for every
        // `ExternBinding::CoreFunc(fh)` import so wasm can call into
        // the host closure the guest expects.  Each native carries
        // the callback-table slot as `NativeSymbol.attachment`; the
        // shared trampoline recovers it at guest-call time.
        //
        // Ownership: every C-string (module_name, per-symbol name,
        // per-symbol signature) and the `NativeSymbol` array itself
        // must outlive every future guest instantiation that references
        // the import.  We keep all of it on `self.registered_natives`
        // (a `RegisteredNativesBatch` per WAMR module_name) so the
        // engine's [`Drop`] can call `wasm_runtime_unregister_natives`
        // and reclaim the WAMR-side entries before the storage drops.
        // Prior iterations leaked all four allocations per import via
        // `Box::leak`; those leaks scaled with test-suite length and
        // could not be reclaimed because wamr-sys did not yet expose
        // the unregister call.  v1.1.0 does — see
        // `ffi::native::unregister_native_symbol_pool` and the Drop
        // impl at the bottom of this module.
        //
        // Symbols are grouped by import module_name — WAMR's
        // `wasm_runtime_register_natives` takes a single module_name +
        // an array of symbols under it, so we build one batch per
        // distinct module.
        {
            use std::collections::BTreeMap;
            // Per-module intermediate storage: symbol_names + signatures
            // are collected in parallel with the NativeSymbol array so
            // the raw pointers on each NativeSymbol point into stable
            // heap storage (CString on the Vec) as soon as we move
            // everything into the RegisteredNativesBatch.
            struct ModuleBatch {
                symbol_names: Vec<std::ffi::CString>,
                signatures: Vec<std::ffi::CString>,
                symbols: Vec<wamr_sys::NativeSymbol>,
            }
            let mut by_module: BTreeMap<String, ModuleBatch> = BTreeMap::new();
            // First: fold in the dispatcher-indirected slots we
            // reserved above.  These have no source FuncHandle — the
            // slot points at a `DispatcherId` entry we installed
            // directly on the callback_table.  Signature comes from
            // the FuncBinding's declared ty.
            for (key, callback_id, slot) in &dispatcher_bindings {
                let ty = self.callback_table.get(*slot)?.func_type().clone();
                let sig = wamr_signature_of(&ty)?;
                let symbol_c = std::ffi::CString::new(key.name.as_bytes()).map_err(|e| {
                    Error::Invalid(format!(
                        "ExternBinding::Func import name (callback_id = {callback_id}): {e}"
                    ))
                })?;
                let entry = by_module
                    .entry(key.module.clone())
                    .or_insert_with(|| ModuleBatch {
                        symbol_names: Vec::new(),
                        signatures: Vec::new(),
                        symbols: Vec::new(),
                    });
                entry.symbol_names.push(symbol_c);
                entry.signatures.push(sig);
                let symbol_ptr = entry.symbol_names.last().unwrap().as_ptr();
                let sig_ptr = entry.signatures.last().unwrap().as_ptr();
                entry.symbols.push(wamr_sys::NativeSymbol {
                    symbol: symbol_ptr,
                    func_ptr: wamr_dispatch_trampoline as *mut core::ffi::c_void,
                    signature: sig_ptr,
                    #[allow(clippy::cast_possible_truncation)]
                    attachment: *slot as *mut core::ffi::c_void,
                });
            }
            for imp in imports {
                let ExternBinding::CoreFunc(fh) = &imp.binding else {
                    continue;
                };
                // The FuncHandle came from `create_host_func` on THIS
                // engine — its opaque handle → funcs-table row is a
                // WamrFunctionRef::Callback{slot}.  Look it up.
                let slot = {
                    let tables = self.tables.borrow();
                    match tables.funcs.get(*fh)? {
                        WamrFunctionRef::Callback { slot } => *slot as usize,
                        WamrFunctionRef::Sdk { .. } => {
                            return Err(unsupported(
                                "instantiate: ExternBinding::CoreFunc references a WAMR-side \
                                 exported function (WamrFunctionRef::Sdk); passing an already-\
                                 instantiated func as an import is not wired.  Use \
                                 create_host_func for host-supplied closures.",
                            ));
                        }
                    }
                };
                // Fetch the callback's declared FuncType so we can
                // derive the WAMR sig string.
                let ty = self.callback_table.get(slot)?.func_type().clone();
                let sig = wamr_signature_of(&ty)?;
                let symbol_c = std::ffi::CString::new(imp.key.name.as_bytes())
                    .map_err(|e| Error::Invalid(format!("import name: {e}")))?;
                let entry = by_module
                    .entry(imp.key.module.clone())
                    .or_insert_with(|| ModuleBatch {
                        symbol_names: Vec::new(),
                        signatures: Vec::new(),
                        symbols: Vec::new(),
                    });
                // SAFETY note: pushing to Vec<CString> is safe (CString
                // owns heap storage; moving the CString element doesn't
                // move the storage), so the `.as_ptr()` captured after
                // push stays valid across further Vec growth as long as
                // the parent Vec isn't dropped.  We reserve capacity
                // ahead of the pushes so as_ptr() is stable — actually
                // CString.as_ptr() is stable regardless of the parent
                // Vec's reallocation because CString owns its own heap.
                entry.symbol_names.push(symbol_c);
                entry.signatures.push(sig);
                let symbol_ptr = entry.symbol_names.last().unwrap().as_ptr();
                let sig_ptr = entry.signatures.last().unwrap().as_ptr();
                entry.symbols.push(wamr_sys::NativeSymbol {
                    symbol: symbol_ptr,
                    func_ptr: wamr_dispatch_trampoline as *mut core::ffi::c_void,
                    signature: sig_ptr,
                    #[allow(clippy::cast_possible_truncation)]
                    attachment: slot as *mut core::ffi::c_void,
                });
            }
            for (module_name, batch) in by_module {
                let module_c = std::ffi::CString::new(module_name.as_bytes())
                    .map_err(|e| Error::Invalid(format!("import module: {e}")))?;
                let mut symbols_boxed = batch.symbols.into_boxed_slice();
                let n = symbols_boxed.len() as u32;
                let module_name_ptr = module_c.as_ptr();
                let symbols_ptr = symbols_boxed.as_mut_ptr();
                // Move the batch into engine-owned storage FIRST so the
                // C-strings + Box<[NativeSymbol]> outlive the registration.
                self.registered_natives
                    .borrow_mut()
                    .push(RegisteredNativesBatch {
                        module_name: module_c,
                        symbol_names: batch.symbol_names,
                        signatures: batch.signatures,
                        symbols: symbols_boxed,
                    });
                // SAFETY: `module_name_ptr` + `symbols_ptr` point into
                // the CString / Box<[NativeSymbol]> we just moved into
                // `registered_natives`; both allocations own stable heap
                // storage that outlives every future guest call.  Use
                // `_raw` variant — the trampoline expects the
                // `void(exec_env, uint64* args)` ABI, not the C-ABI
                // per-arg calling convention the non-raw variant uses.
                let ok = unsafe {
                    wamr_sys::wasm_runtime_register_natives_raw(
                        module_name_ptr,
                        symbols_ptr,
                        n,
                    )
                };
                if !ok {
                    return Err(uninstantiable_err(format!(
                        "wasm_runtime_register_natives failed for module '{}' ({} symbols)",
                        // Re-borrow to read the module_name for the diagnostic.
                        self.registered_natives
                            .borrow()
                            .last()
                            .map(|b| b.module_name.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        n,
                    )));
                }
            }
        }

        resources::ensure_thread_env();
        let rt = resources::wamr_runtime().map_err(uninstantiable_err)?;
        // Re-load the module now that the natives are registered.
        // WAMR resolves imports at LOAD time; the initial load in
        // `compile` predates the register_natives calls above, so
        // the module's import table has the callback imports marked
        // unresolved.  Rebuilding from the retained bytes gives the
        // loader a fresh chance to link them.  For modules with no
        // CoreFunc imports the re-load is a small cost but correctness
        // is unchanged.
        let (fresh_module, inst_result) = {
            let tables = self.tables.borrow();
            let module = tables.modules.get(m)?;
            let fresh = wamr_rust_sdk::module::Module::from_buf(
                rt,
                &module.bytes,
                "core-module",
            )
            .map_err(|e| uninstantiable_err(format!("re-load for import linking: {e:?}")))?;
            // v1.0.0 `Instance::new_with_args(runtime, module, stack, heap)`
            let inst = wamr_rust_sdk::instance::Instance::new_with_args(
                rt,
                &fresh,
                /* stack_size */ 64 * 1024,
                /* heap_size  */ 64 * 1024,
            );
            (fresh, inst)
        };
        // Keep the fresh module alive by replacing the stored module.
        // The Instance holds an internal pointer into the loaded
        // module state; the SDK's Instance does NOT retain the
        // Module for us, so dropping `fresh` here would invalidate
        // the instance.  Overwrite the modules-table row.
        {
            let mut tables = self.tables.borrow_mut();
            let bytes_clone = tables.modules.get(m)?.bytes.clone();
            // Drop the old row before writing the new one.  The
            // HandleTable API is `remove(handle) -> Result<T>` +
            // `insert(value) -> Handle`; a fresh insert here bumps
            // the generation, so callers should treat the original
            // handle as stale after `instantiate`.
            let _ = tables.modules.remove(m);
            let _ = tables.modules.insert(WamrModule {
                inner: fresh_module,
                bytes: bytes_clone,
            });
        }
        let inst = inst_result
            .map_err(|e| uninstantiable_err(format!("{e:?}")))?;
        Ok(self
            .tables
            .borrow_mut()
            .instances
            .insert(WamrInstance { inner: inst }))
    }

    #[cfg(not(feature = "wamr"))]
    fn instantiate(
        &self,
        _m: ModuleHandle,
        _imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instantiate requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn instance_export_func(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        resources::ensure_thread_env();
        // Bypass `Function::find_export_func` / `Function::call` — see
        // the doc-block on `WamrFunctionRef::Sdk` for the SIGSEGV
        // rationale.  Use `wasm_runtime_lookup_function` directly and
        // store the raw `wasm_function_inst_t` pointer.
        let name_c = match std::ffi::CString::new(name) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let tables = self.tables.borrow();
        let inst_ref = tables.instances.get(i)?;
        // SAFETY: `get_inner_instance()` returns a live pointer for as
        // long as `inst_ref` (borrowed from the engine's HandleTable)
        // is not dropped.  The C call reads the name and returns a
        // borrowed function pointer whose lifetime is bounded by the
        // module instance's lifetime.
        let func_inst = unsafe {
            wamr_sys::wasm_runtime_lookup_function(
                inst_ref.inner.get_inner_instance(),
                name_c.as_ptr(),
            )
        };
        drop(tables);
        if func_inst.is_null() {
            return Ok(None);
        }
        Ok(Some(self.tables.borrow_mut().funcs.insert(
            WamrFunctionRef::Sdk {
                parent_instance: i,
                func_inst,
                // `instance_export_func` funcs don't have a table-slot
                // origin — they're module-level exports.  Only
                // `table_get`-minted Sdk rows carry an origin for the
                // ADR-016 non-null-init reprojection path.
                origin: None,
            },
        )))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_func(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance_export_func \
             requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn instance_export_memory(
        &self,
        i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        // WAMR's v1.0.0 `wamr-sys` tag has no `wasm_runtime_get_memory`,
        // but every module instance always exposes exactly one default
        // memory reachable through `wasm_runtime_addr_app_to_native`.
        // For adapter-wasm-cm and every guest we ship today the memory
        // export we care about IS that default memory, so returning a
        // handle to it satisfies `instance_export_memory` in the
        // single-memory case.
        //
        // Multi-memory guests would need `wasm_runtime_get_memory` in
        // wamr-sys — ADR-013 Blocker 1 follow-up.
        resources::ensure_thread_env();
        let instance_ptr = {
            let tables = self.tables.borrow();
            let inst = tables.instances.get(i)?;
            inst.inner.get_inner_instance()
        };
        Ok(Some(
            self.tables
                .borrow_mut()
                .memories
                .insert(WamrMemoryRef { instance_ptr }),
        ))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_memory(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance_export_memory \
             requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn instance_export_table(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        // v1.1.0 unlock: `wasm_runtime_get_export_table_inst` present.
        // Probe via the same call the per-op re-fetch uses so we
        // return None cleanly when the export is missing.
        resources::ensure_thread_env();
        let name_c = match std::ffi::CString::new(name) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let instance_ptr = {
            let tables = self.tables.borrow();
            tables.instances.get(i)?.inner.get_inner_instance()
        };
        let mut tbl: wamr_sys::wasm_table_inst_t = unsafe { core::mem::zeroed() };
        // SAFETY: extern C call; `tbl` is stack-allocated and written
        // by WAMR when the export is found.
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_table_inst(instance_ptr, name_c.as_ptr(), &mut tbl)
        };
        if !ok {
            return Ok(None);
        }
        // ADR-016 best-effort proxy lookup.  Four proxies per table:
        //   * `_grow` / `_set_funcref` — null-init (i32 == -1) or
        //     same-table src-slot fallback via a runtime branch.
        //   * `_grow_at` / `_set_at` — non-null init sourced from a
        //     same-table src-slot only; used when the caller passes a
        //     `Value::FuncRef(Some(fh))` whose FuncHandle was minted
        //     by `table_get` on THIS table (see
        //     `WamrFunctionRef::Sdk::origin` +
        //     `TableFuncRefOrigin`).
        // Missing proxies aren't an error — they surface later as
        // `HostEngine::table_grow` / `table_set` returning
        // `UnsupportedFeature`.
        let grow_name = format!("__wasmcm_proxy__table_grow__{name}");
        let set_name = format!("__wasmcm_proxy__table_set_funcref__{name}");
        let grow_at_name = format!("__wasmcm_proxy__table_grow_at__{name}");
        let set_at_name = format!("__wasmcm_proxy__table_set_at__{name}");
        let grow_externref_name = format!("__wasmcm_proxy__table_grow_externref__{name}");
        let set_externref_name = format!("__wasmcm_proxy__table_set_externref__{name}");
        let grow_proxy = self.instance_export_func(i, &grow_name).ok().flatten();
        let set_proxy = self.instance_export_func(i, &set_name).ok().flatten();
        let grow_at_proxy = self.instance_export_func(i, &grow_at_name).ok().flatten();
        let set_at_proxy = self.instance_export_func(i, &set_at_name).ok().flatten();
        let grow_externref_proxy = self
            .instance_export_func(i, &grow_externref_name)
            .ok()
            .flatten();
        let set_externref_proxy = self
            .instance_export_func(i, &set_externref_name)
            .ok()
            .flatten();
        let grow_externref_val_name =
            format!("__wasmcm_proxy__table_grow_externref_val__{name}");
        let set_externref_val_name =
            format!("__wasmcm_proxy__table_set_externref_val__{name}");
        let grow_externref_val_proxy = self
            .instance_export_func(i, &grow_externref_val_name)
            .ok()
            .flatten();
        let set_externref_val_proxy = self
            .instance_export_func(i, &set_externref_val_name)
            .ok()
            .flatten();

        Ok(Some(self.tables.borrow_mut().tables.insert(WamrTableRef {
            instance_ptr,
            export_name: name.to_string(),
            parent_instance: i,
            grow_proxy,
            set_proxy,
            grow_at_proxy,
            set_at_proxy,
            grow_externref_proxy,
            set_externref_proxy,
            grow_externref_val_proxy,
            set_externref_val_proxy,
        })))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_table(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance_export_table requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn instance_export_global(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        // v1.1.0 unlock: `wasm_runtime_get_export_global_inst` present.
        resources::ensure_thread_env();
        let name_c = match std::ffi::CString::new(name) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let instance_ptr = {
            let tables = self.tables.borrow();
            tables.instances.get(i)?.inner.get_inner_instance()
        };
        let mut g: wamr_sys::wasm_global_inst_t = unsafe { core::mem::zeroed() };
        // SAFETY: extern C call; `g` is stack-allocated and written
        // by WAMR when the export is found.
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_global_inst(instance_ptr, name_c.as_ptr(), &mut g)
        };
        if !ok {
            return Ok(None);
        }
        Ok(Some(self.tables.borrow_mut().globals.insert(WamrGlobalRef {
            instance_ptr,
            export_name: name.to_string(),
        })))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_global(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance_export_global requires the WAMR SDK.",
        ))
    }

    // -------------------- Functions --------------------

    #[cfg(feature = "wamr")]
    fn func_type_of(&self, f: FuncHandle) -> FuncType {
        // Post-a974887 unlock: `WamrFunctionRef::Sdk` stores the raw
        // `wasm_function_inst_t` directly, so we can call
        // `ffi::reflection::function_type` without needing the SDK's
        // (still-private) `Function::get_inner_function()` accessor.
        //
        // The trait is infallible; on any lookup or reflection failure
        // we return an empty FuncType (matches the historical
        // placeholder-behaviour so callers that grep for empty as a
        // sentinel stay working).
        let empty = FuncType { params: Vec::new(), results: Vec::new() };
        let tables = self.tables.borrow();
        let entry = match tables.funcs.get(f) {
            Ok(e) => e,
            Err(_) => return empty,
        };
        match entry {
            WamrFunctionRef::Callback { slot } => {
                let slot = *slot as usize;
                drop(tables);
                match self.callback_table.get(slot) {
                    Ok(e) => e.func_type().clone(),
                    Err(_) => empty,
                }
            }
            WamrFunctionRef::Sdk { parent_instance, func_inst, .. } => {
                let func_inst = *func_inst;
                let parent = *parent_instance;
                let instance_ptr = match tables.instances.get(parent) {
                    Ok(inst) => inst.inner.get_inner_instance(),
                    Err(_) => return empty,
                };
                drop(tables);
                match ffi::reflection::function_type(func_inst, instance_ptr) {
                    Ok((params, results)) => FuncType {
                        params: params.into_iter().map(valkind_to_valtype).collect(),
                        results: results.into_iter().map(valkind_to_valtype).collect(),
                    },
                    Err(_) => empty,
                }
            }
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn func_type_of(&self, _f: FuncHandle) -> FuncType {
        FuncType {
            params: Vec::new(),
            results: Vec::new(),
        }
    }

    #[cfg(feature = "wamr")]
    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        // Snapshot the discriminant + minimal fields so the borrow is
        // released before either dispatch path executes.
        enum Snap {
            Sdk(
                wasmcm_host_api::InstanceHandle,
                wamr_sys::wasm_function_inst_t,
            ),
            Callback(u32),
        }
        let snap: Snap = {
            let tables = self.tables.borrow();
            match tables.funcs.get(f)? {
                WamrFunctionRef::Sdk { parent_instance, func_inst, .. } => {
                    Snap::Sdk(*parent_instance, *func_inst)
                }
                WamrFunctionRef::Callback { slot } => Snap::Callback(*slot),
            }
        };
        match snap {
            Snap::Callback(slot) => {
                // Route directly through the engine's callback table.
                // Ext / Async arms receive `&self` as `&dyn HostEngine`.
                self.callback_table.dispatch(slot as usize, self, args)
            }
            Snap::Sdk(parent, func_inst) => {
                resources::ensure_thread_env();
                // Grab the module_inst up-front — needed by the
                // ExternRef arm of the argv-marshal loop to call
                // `wasm_externref_obj2ref`.
                let module_inst = {
                    let tables = self.tables.borrow();
                    let inst_ref = tables.instances.get(parent)?;
                    inst_ref.inner.get_inner_instance()
                };
                // Build argv per WAMR's cell convention: each i32/f32
                // param takes 1 u32 cell, i64/f64 takes 2.  argc =
                // total cells consumed by params (NOT arg count).
                let mut argv: Vec<u32> = Vec::new();
                let mut argc_cells: u32 = 0;
                for a in args {
                    match *a {
                        Value::I32(x) => {
                            argv.push(x as u32);
                            argc_cells += 1;
                        }
                        Value::I64(x) => {
                            argv.push((x as u64) as u32);
                            argv.push(((x as u64) >> 32) as u32);
                            argc_cells += 2;
                        }
                        Value::F32(x) => {
                            argv.push(x.to_bits());
                            argc_cells += 1;
                        }
                        Value::F64(x) => {
                            let bits = x.to_bits();
                            argv.push(bits as u32);
                            argv.push((bits >> 32) as u32);
                            argc_cells += 2;
                        }
                        // ExternRef: raw-natives ABI passes externref
                        // slots through as opaque u64 without invoking
                        // `wasm_externref_ref2obj` / `_obj2ref`
                        // conversion.  Empirically verified by
                        // observing `argv[0]` on the return path
                        // holding the exact u64 the trampoline wrote.
                        // Identity marshaling on both sides — the
                        // trampoline arg-decode does the same
                        // (see `wamr_dispatch_trampoline`).  Null
                        // convention: u32::MAX (WAMR's `NULL_REF`
                        // sentinel in non-GC mode) → `ExternRef(None)`.
                        Value::ExternRef(None) => {
                            argv.push(u32::MAX);
                            argc_cells += 1;
                        }
                        Value::ExternRef(Some(obj_u64)) => {
                            // Push low-32 bits — WAMR's argv is
                            // uint32-slotted; the guest sees this as
                            // its externref value.
                            #[allow(clippy::cast_possible_truncation)]
                            argv.push(obj_u64 as u32);
                            argc_cells += 1;
                        }
                        Value::V128(_) | Value::FuncRef(_) => {
                            return Err(unsupported(
                                "v128 / funcref values across the HostEngine boundary are \
                                 not wired for the WAMR backend today (externref IS wired \
                                 as of this landing).",
                            ));
                        }
                    }
                }
                // Re-borrow for result-count metadata.
                let tables = self.tables.borrow();
                // SAFETY: raw C calls; module_inst + func_inst are
                // live for the duration of this call because inst_ref
                // is borrowed from the engine's HandleTable.
                let result_count =
                    unsafe { wamr_sys::wasm_func_get_result_count(func_inst, module_inst) };
                let result_slots = if result_count == 0 {
                    0
                } else {
                    let mut result_type: wamr_sys::wasm_valkind_t = 0;
                    unsafe {
                        wamr_sys::wasm_func_get_result_types(
                            func_inst,
                            module_inst,
                            &mut result_type,
                        );
                    }
                    match u32::from(result_type) {
                        wamr_sys::wasm_valkind_enum_WASM_I64 => 2,
                        wamr_sys::wasm_valkind_enum_WASM_F64 => 2,
                        _ => 1,
                    }
                };
                // Grow argv so [0..result_slots] is a valid write
                // target for WAMR's return marshalling — this is the
                // fix for the SDK v1.0.0 SIGSEGV where 0-arg /
                // i32-result functions had an empty argv Vec whose
                // as_mut_ptr() was dangling.
                let needed = argc_cells.max(result_slots) as usize;
                if argv.len() < needed {
                    argv.resize(needed, 0);
                }
                let exec_env = unsafe {
                    wamr_sys::wasm_runtime_get_exec_env_singleton(module_inst)
                };
                if exec_env.is_null() {
                    return Err(trap_err(
                        "wasm_runtime_get_exec_env_singleton returned NULL".to_string(),
                    ));
                }
                // Blocker-2: publish the engine pointer to
                // ENGINE_TLS for the duration of `wasm_runtime_call_wasm`
                // so the shared native-symbol trampoline
                // (`wamr_dispatch_trampoline`) can recover it when
                // guest wasm reaches into a `create_host_func`-minted
                // native import.  Save-and-restore so nested calls
                // work correctly.
                let prev_engine = ENGINE_TLS.with(|e| e.replace(self as *const WamrEngine));
                let ok = unsafe {
                    wamr_sys::wasm_runtime_call_wasm(
                        exec_env,
                        func_inst,
                        argc_cells,
                        argv.as_mut_ptr(),
                    )
                };
                ENGINE_TLS.with(|e| e.set(prev_engine));
                if !ok {
                    let exc_ptr = unsafe { wamr_sys::wasm_runtime_get_exception(module_inst) };
                    let exc = if exc_ptr.is_null() {
                        "<no exception message>".to_string()
                    } else {
                        // SAFETY: WAMR guarantees a NUL-terminated
                        // string when non-null.
                        unsafe { std::ffi::CStr::from_ptr(exc_ptr) }
                            .to_string_lossy()
                            .into_owned()
                    };
                    return Err(trap_err(format!("wasm_runtime_call_wasm: {exc}")));
                }
                drop(tables);
                if result_count == 0 {
                    return Ok(Vec::new());
                }
                // Decode the return value from argv[0..result_slots].
                let mut result_type: wamr_sys::wasm_valkind_t = 0;
                {
                    let tables = self.tables.borrow();
                    let inst_ref = tables.instances.get(parent)?;
                    let module_inst = inst_ref.inner.get_inner_instance();
                    unsafe {
                        wamr_sys::wasm_func_get_result_types(
                            func_inst,
                            module_inst,
                            &mut result_type,
                        );
                    }
                }
                let out = match u32::from(result_type) {
                    wamr_sys::wasm_valkind_enum_WASM_I64 => {
                        let lo = u64::from(argv[0]);
                        let hi = u64::from(argv[1]);
                        Value::I64(((hi << 32) | lo) as i64)
                    }
                    wamr_sys::wasm_valkind_enum_WASM_F32 => Value::F32(f32::from_bits(argv[0])),
                    wamr_sys::wasm_valkind_enum_WASM_F64 => {
                        let lo = u64::from(argv[0]);
                        let hi = u64::from(argv[1]);
                        Value::F64(f64::from_bits((hi << 32) | lo))
                    }
                    // WAMR non-GC: externref kind = 128.  Result cell
                    // holds the raw externref u32 (identity
                    // marshaling — see the arg-encode block above for
                    // why we don't call ref2obj here).  u32::MAX =
                    // NULL_REF sentinel → `ExternRef(None)`.
                    128 => {
                        let raw = argv[0];
                        if raw == u32::MAX {
                            Value::ExternRef(None)
                        } else {
                            Value::ExternRef(Some(u64::from(raw)))
                        }
                    }
                    // Default (including WASM_I32 = 0): treat as i32.
                    _ => Value::I32(argv[0] as i32),
                };
                Ok(vec![out])
            }
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        // Under the default build the funcs table only holds the
        // Callback arm (Sdk is feature-gated out). Dispatch through
        // the callback table.
        let slot = {
            let tables = self.tables.borrow();
            match tables.funcs.get(f)? {
                WamrFunctionRef::Callback { slot } => *slot,
            }
        };
        self.callback_table.dispatch(slot as usize, self, args)
    }

    fn create_host_func(
        &self,
        ty: FuncType,
        callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        // ADR-013 Blocker-2 (create-side): reserve a pool slot, stash
        // the closure in `callback_table`, mint a
        // `WamrFunctionRef::Callback` in the funcs table. `call`
        // dispatches directly through `callback_table` — the WAMR-
        // native trampoline path activates once `instantiate` learns
        // to link `ExternBinding::Func` / `ExternBinding::CoreFunc`
        // through the pool (`ffi::native::register_native_symbol_pool`
        // + `wasm_runtime_get_function_attachment`; scaffolded in
        // `WamrEngine::init_callback_pool`).
        self.install_callback_slot(CallbackEntry::Narrow { ty, cb: callback })
    }

    fn create_host_func_ext(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        // Widened surface uses the same pool machinery; only the
        // `CallbackEntry` arm differs. `call` passes `&self` as the
        // `&dyn HostEngine` the closure expects.
        self.install_callback_slot(CallbackEntry::Ext { ty, cb: callback })
    }

    fn create_host_func_async(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackAsync,
    ) -> Result<FuncHandle, Error> {
        // Async surface is byte-identical to Ext per-call; a distinct
        // arm is stored for introspection only. WAMR v1.0.0 has no
        // fiber support, so async callbacks MUST behave synchronously
        // here — a follow-up may either require the callback to block
        // internally or restructure canon-lower to yield outside the
        // WAMR call.
        self.install_callback_slot(CallbackEntry::Async { ty, cb: callback })
    }

    // -------------------- Memory --------------------

    fn memory_type_of(&self, _m: MemoryHandle) -> MemoryType {
        // Blocker 1 — no SDK surface today.
        MemoryType {
            min_pages: 0,
            max_pages: None,
            shared: false,
            is64: false,
        }
    }

    #[cfg(feature = "wamr")]
    fn memory_size_pages(&self, m: MemoryHandle) -> u64 {
        // Trait return is `u64` with no error channel; collapse any
        // FFI-side failure to 0 (matches "no memory means zero pages"
        // per the WASM spec convention).  Rich diagnostic still available
        // through `ffi::memory_size_pages` for callers that want it.
        let instance_ptr = {
            let tables = self.tables.borrow();
            let Ok(mr) = tables.memories.get(m) else { return 0 };
            mr.instance_ptr
        };
        ffi::memory_size_pages(instance_ptr).unwrap_or(0)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_size_pages(&self, _m: MemoryHandle) -> u64 {
        0
    }

    #[cfg(feature = "wamr")]
    fn memory_grow(&self, m: MemoryHandle, delta_pages: u64) -> Result<u64, Error> {
        // v1.1.0 unlock: `wasm_runtime_enlarge_memory(inst, delta)`
        // present.  ADR-014 trait doc says memory_grow returns the size
        // BEFORE growth.  WAMR doesn't return that on the grow call
        // itself, but the address-range trick from `ffi::memory_size_pages`
        // gives us the real previous-page-count via public API — snapshot
        // it, grow, return the snapshot.
        resources::ensure_thread_env();
        let tables = self.tables.borrow();
        let mr = tables.memories.get(m)?;
        let instance_ptr = mr.instance_ptr;
        drop(tables);
        let prev_pages = ffi::memory_size_pages(instance_ptr).unwrap_or(0);
        // SAFETY: extern C; instance_ptr is live for the duration.
        let ok = unsafe { wamr_sys::wasm_runtime_enlarge_memory(instance_ptr, delta_pages) };
        if !ok {
            return Err(Error::Trap(TrapCode::Other(
                "wasm_runtime_enlarge_memory returned false".to_string(),
            )));
        }
        Ok(prev_pages)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_grow(&self, _m: MemoryHandle, _delta_pages: u64) -> Result<u64, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; memory_grow requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn memory_read(&self, m: MemoryHandle, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        let tables = self.tables.borrow();
        let mr = tables.memories.get(m)?;
        ffi::memory_read(mr.instance_ptr, offset, length).map_err(ffi_to_engine_err)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_read(&self, _m: MemoryHandle, _offset: u64, _length: u64) -> Result<Vec<u8>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; memory_read requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn memory_write(&self, m: MemoryHandle, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let tables = self.tables.borrow();
        let mr = tables.memories.get(m)?;
        ffi::memory_write(mr.instance_ptr, offset, bytes).map_err(ffi_to_engine_err)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_write(&self, _m: MemoryHandle, _offset: u64, _bytes: &[u8]) -> Result<(), Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; memory_write requires the WAMR SDK.",
        ))
    }

    fn memory_read_u8(&self, m: MemoryHandle, offset: u64) -> Result<u8, Error> {
        Ok(self.memory_read(m, offset, 1)?[0])
    }
    fn memory_read_u16(&self, m: MemoryHandle, offset: u64) -> Result<u16, Error> {
        let b = self.memory_read(m, offset, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn memory_read_u32(&self, m: MemoryHandle, offset: u64) -> Result<u32, Error> {
        let b = self.memory_read(m, offset, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn memory_read_u64(&self, m: MemoryHandle, offset: u64) -> Result<u64, Error> {
        let b = self.memory_read(m, offset, 8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn memory_read_f32(&self, m: MemoryHandle, offset: u64) -> Result<f32, Error> {
        Ok(f32::from_bits(self.memory_read_u32(m, offset)?))
    }
    fn memory_read_f64(&self, m: MemoryHandle, offset: u64) -> Result<f64, Error> {
        Ok(f64::from_bits(self.memory_read_u64(m, offset)?))
    }

    fn memory_write_u8(&self, m: MemoryHandle, offset: u64, v: u8) -> Result<(), Error> {
        self.memory_write(m, offset, &[v])
    }
    fn memory_write_u16(&self, m: MemoryHandle, offset: u64, v: u16) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_u32(&self, m: MemoryHandle, offset: u64, v: u32) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_u64(&self, m: MemoryHandle, offset: u64, v: u64) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_f32(&self, m: MemoryHandle, offset: u64, v: f32) -> Result<(), Error> {
        self.memory_write_u32(m, offset, v.to_bits())
    }
    fn memory_write_f64(&self, m: MemoryHandle, offset: u64, v: f64) -> Result<(), Error> {
        self.memory_write_u64(m, offset, v.to_bits())
    }

    // -------------------- Tables --------------------

    #[cfg(feature = "wamr")]
    fn table_type_of(&self, t: TableHandle) -> TableType {
        // v1.1.0 unlock: re-fetch the wasm_table_inst_t via the
        // stored export name; read `elem_kind` + `cur_size` + `max_size`.
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let Ok(r) = tables.tables.get(t) else {
                return TableType { element: ValType::FuncRef, min: 0, max: None };
            };
            let Ok(c) = std::ffi::CString::new(r.export_name.as_bytes()) else {
                return TableType { element: ValType::FuncRef, min: 0, max: None };
            };
            (r.instance_ptr, c)
        };
        let mut tbl: wamr_sys::wasm_table_inst_t = unsafe { core::mem::zeroed() };
        // SAFETY: extern C; instance_ptr live via HandleTable row.
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_table_inst(instance_ptr, name_c.as_ptr(), &mut tbl)
        };
        if !ok {
            return TableType { element: ValType::FuncRef, min: 0, max: None };
        }
        let element = match u32::from(tbl.elem_kind) {
            wamr_sys::wasm_valkind_enum_WASM_FUNCREF => ValType::FuncRef,
            k if k == 128 => ValType::ExternRef,
            _ => ValType::FuncRef,
        };
        let max = if tbl.max_size == u32::MAX {
            None
        } else {
            Some(tbl.max_size)
        };
        TableType { element, min: tbl.cur_size, max }
    }

    #[cfg(not(feature = "wamr"))]
    fn table_type_of(&self, _t: TableHandle) -> TableType {
        TableType { element: ValType::FuncRef, min: 0, max: None }
    }

    #[cfg(feature = "wamr")]
    fn table_size(&self, t: TableHandle) -> u32 {
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let Ok(r) = tables.tables.get(t) else { return 0 };
            let Ok(c) = std::ffi::CString::new(r.export_name.as_bytes()) else { return 0 };
            (r.instance_ptr, c)
        };
        let mut tbl: wamr_sys::wasm_table_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_table_inst(instance_ptr, name_c.as_ptr(), &mut tbl)
        };
        if !ok { 0 } else { tbl.cur_size }
    }

    #[cfg(not(feature = "wamr"))]
    fn table_size(&self, _t: TableHandle) -> u32 {
        0
    }

    #[cfg(feature = "wamr")]
    fn table_grow(&self, t: TableHandle, delta: u32, init: Value) -> Result<u32, Error> {
        // ADR-016 routing.  Two proxy paths for grow:
        //
        //   * null init OR non-null init sourced from the same table
        //     (via TableFuncRefOrigin from `table_get`) → the null path
        //     goes through `_grow` with the `-1` sentinel; the same-
        //     table non-null path goes through `_grow_at` with
        //     `src_slot = origin.source_index`.
        //
        //   * Non-null init sourced from a DIFFERENT table, or from
        //     `instance_export_func` (no origin) → refuse: the raw-
        //     natives ABI has no channel to reproject a FuncHandle
        //     that isn't in the target table's namespace already.
        let (
            grow_proxy,
            grow_at_proxy,
            grow_externref_proxy,
            grow_externref_val_proxy,
            target_table,
            export_name,
        ) = {
            let tables = self.tables.borrow();
            let tr = tables.tables.get(t)?;
            (
                tr.grow_proxy,
                tr.grow_at_proxy,
                tr.grow_externref_proxy,
                tr.grow_externref_val_proxy,
                t,
                tr.export_name.clone(),
            )
        };
        // Decide which proxy + args based on the init value.
        enum Route {
            NullOrSameTable {
                proxy: FuncHandle,
                init_arg: i32,
            },
            SameTableAt {
                proxy: FuncHandle,
                src_slot: u32,
            },
            ExternrefNull {
                proxy: FuncHandle,
            },
            ExternrefVal {
                proxy: FuncHandle,
                value: Value,
            },
        }
        let route = match init {
            Value::FuncRef(None) => {
                let Some(proxy) = grow_proxy else {
                    return Err(unsupported(&format!(
                        "table_grow is a WAMR-DESIGN limitation.  The guest does not \
                         export the ADR-016 proxy \
                         `__wasmcm_proxy__table_grow__{export_name}` — apply \
                         `inject_wamr_proxies(bytes)` before `WamrEngine::compile` or add \
                         the export by hand.  See ADR-016 and \
                         ffi::upstream_status::TABLE_GROW.",
                    )));
                };
                Route::NullOrSameTable {
                    proxy,
                    init_arg: proxy_inject::NULL_FUNCREF_SENTINEL,
                }
            }
            Value::FuncRef(Some(fh)) => {
                // Inspect the FuncHandle's origin.
                let origin = {
                    let tables = self.tables.borrow();
                    match tables.funcs.get(fh)? {
                        WamrFunctionRef::Sdk { origin, .. } => *origin,
                        WamrFunctionRef::Callback { .. } => None,
                    }
                };
                match origin {
                    Some(origin) if origin.source_table == target_table => {
                        let Some(proxy) = grow_at_proxy else {
                            return Err(unsupported(&format!(
                                "table_grow with non-null init needs the ADR-016 \
                                 `__wasmcm_proxy__table_grow_at__{export_name}` proxy — \
                                 apply `inject_wamr_proxies(bytes)` before \
                                 `WamrEngine::compile` (proxy quartet added post-a77088c).",
                            )));
                        };
                        Route::SameTableAt {
                            proxy,
                            src_slot: origin.source_index,
                        }
                    }
                    _ => {
                        return Err(unsupported(
                            "table_grow with a non-null FuncRef init requires the \
                             FuncHandle to originate from `table_get` on the SAME table — \
                             cross-table + create_host_func-minted FuncHandles have no \
                             guest-visible src_slot the ADR-016 `_grow_at_` proxy can \
                             reference.  See ADR-016 §6.",
                        ));
                    }
                }
            }
            Value::ExternRef(None) => {
                let Some(proxy) = grow_externref_proxy else {
                    return Err(unsupported(&format!(
                        "table_grow with a null externref init needs the ADR-016 \
                         `__wasmcm_proxy__table_grow_externref__{export_name}` proxy — \
                         apply `inject_wamr_proxies(bytes)` before `WamrEngine::compile` \
                         (proxy pair added for externref-typed tables post-db27a19).",
                    )));
                };
                Route::ExternrefNull { proxy }
            }
            Value::ExternRef(Some(_)) => {
                let Some(proxy) = grow_externref_val_proxy else {
                    return Err(unsupported(&format!(
                        "table_grow with a non-null externref init needs the ADR-016 \
                         `__wasmcm_proxy__table_grow_externref_val__{export_name}` proxy \
                         — apply `inject_wamr_proxies(bytes)` before \
                         `WamrEngine::compile` (val-proxy pair added post-dced49d).",
                    )));
                };
                Route::ExternrefVal {
                    proxy,
                    value: init,
                }
            }
            other => {
                return Err(Error::Invalid(format!(
                    "table_grow init must be a FuncRef or ExternRef value; got {other:?}"
                )));
            }
        };
        let delta_arg = Value::I32(delta as i32);
        let (proxy, args): (FuncHandle, Vec<Value>) = match route {
            Route::NullOrSameTable { proxy, init_arg } => {
                (proxy, vec![delta_arg, Value::I32(init_arg)])
            }
            Route::SameTableAt { proxy, src_slot } => {
                (proxy, vec![delta_arg, Value::I32(src_slot as i32)])
            }
            Route::ExternrefNull { proxy } => (proxy, vec![delta_arg]),
            Route::ExternrefVal { proxy, value } => (proxy, vec![delta_arg, value]),
        };
        let results = self.call(proxy, &args)?;
        match results.as_slice() {
            [Value::I32(prev)] => {
                if *prev < 0 {
                    Err(Error::Trap(TrapCode::Other(
                        "ADR-016 table.grow proxy returned -1 (WASM table.grow refused)"
                            .to_string(),
                    )))
                } else {
                    Ok(*prev as u32)
                }
            }
            other => Err(Error::Invalid(format!(
                "ADR-016 table.grow proxy returned unexpected result shape: {other:?}"
            ))),
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn table_grow(&self, _t: TableHandle, _delta: u32, _init: Value) -> Result<u32, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; table_grow requires the WAMR SDK \
             plus (per ADR-016) a guest-exported `__wasmcm_proxy__table_grow__<name>` \
             function.  See docs/wamr-table-mutation-upstream-gap.md and \
             ffi::upstream_status::TABLE_GROW.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn table_get(&self, t: TableHandle, index: u32) -> Result<Value, Error> {
        // v1.1.0 unlock: `wasm_table_get_func_inst` present.  Returns
        // only funcref values; non-funcref (externref, etc.) element
        // kinds still need a generalized `wasm_runtime_get_table_elem`
        // upstream.
        let (instance_ptr, name_c, parent_instance) = {
            let tables = self.tables.borrow();
            let r = tables.tables.get(t)?;
            let c = std::ffi::CString::new(r.export_name.as_bytes()).map_err(|e| {
                Error::Invalid(format!("table export name: {e}"))
            })?;
            (r.instance_ptr, c, r.parent_instance)
        };
        let mut tbl: wamr_sys::wasm_table_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_table_inst(instance_ptr, name_c.as_ptr(), &mut tbl)
        };
        if !ok {
            return Err(Error::InvalidHandle);
        }
        if index >= tbl.cur_size {
            return Err(Error::Invalid(format!(
                "table_get: index {index} out of range (cur_size={})",
                tbl.cur_size,
            )));
        }
        match u32::from(tbl.elem_kind) {
            wamr_sys::wasm_valkind_enum_WASM_FUNCREF => {
                // Workaround for WAMR upstream bug: `table.grow` with
                // `ref.null func` init sign-extends `POP_I32()` (int32
                // = -1) into the uintptr_t `table_elem_type_t` slot,
                // producing u64::MAX (0xFFFFFFFF_FFFFFFFF) instead of
                // the intended 0x00000000_FFFFFFFF NULL_REF value.
                // WAMR's own `wasm_table_get_func_inst` then compares
                // that u64 to `NULL_REF` (a u32 literal → 0x00000000_
                // FFFFFFFF after promotion), mismatches, falls through
                // to `bh_assert(func_idx < function_count)` — which
                // aborts in Debug builds and silently returns garbage
                // in Release.  Pre-check the raw slot for either the
                // spec-correct NULL_REF pattern or the buggy sign-
                // extended one and short-circuit to
                // `Value::FuncRef(None)` before invoking WAMR's C
                // accessor.  See `docs/wamr-table-grow-null-init-bug.md`
                // for the full analysis + minimal repro + suggested
                // upstream fix (`init_val = (uint32)POP_I32()` in
                // `wasm_interp_classic.c::WASM_OP_TABLE_GROW`).
                if !tbl.elems.is_null() {
                    // SAFETY: table_elem_type_t on 64-bit is uintptr_t;
                    // `tbl.elems` was populated by WAMR's
                    // `wasm_runtime_get_export_table_inst` above and is
                    // valid for `tbl.cur_size` slots.  `index` is
                    // bounds-checked earlier in this function.
                    let elems_u64 = tbl.elems.cast::<u64>();
                    let raw = unsafe { *elems_u64.add(index as usize) };
                    const NULL_REF_U32: u64 = 0xFFFF_FFFF;
                    if raw == NULL_REF_U32 || raw == u64::MAX {
                        return Ok(Value::FuncRef(None));
                    }
                }
                let f = unsafe {
                    wamr_sys::wasm_table_get_func_inst(instance_ptr, &tbl, index)
                };
                if f.is_null() {
                    Ok(Value::FuncRef(None))
                } else {
                    // Materialise the raw `wasm_function_inst_t` as a
                    // fresh `WamrFunctionRef::Sdk` row.  The parent
                    // instance was captured in the WamrTableRef at
                    // instance_export_table time; `HostEngine::call`
                    // re-borrows it via the InstanceHandle at dispatch.
                    let fh = self.tables.borrow_mut().funcs.insert(
                        WamrFunctionRef::Sdk {
                            parent_instance,
                            func_inst: f,
                            // Preserve provenance so a later
                            // `HostEngine::table_grow(t, delta,
                            // Value::FuncRef(Some(fh)))` /
                            // `table_set(t, dst, Some(fh))` on THIS
                            // table can reproject via the ADR-016
                            // `_grow_at_` / `_set_at_` proxies with
                            // `src_slot = index`.  Cross-table use
                            // still refuses per ADR-016 §6.
                            origin: Some(resources::TableFuncRefOrigin {
                                source_table: t,
                                source_index: index,
                            }),
                        },
                    );
                    Ok(Value::FuncRef(Some(fh)))
                }
            }
            k if k == 128 => {
                // Externref table — direct-struct workaround for the
                // missing upstream `wasm_runtime_get_table_elem` (see
                // ffi::upstream_status::TABLE_GET).  Slot layout:
                // `uintptr_t` where the low 32 bits are the WAMR-
                // managed externref idx.  Different marshaling than
                // raw-natives (which passes externref identity per
                // the trampoline empirical results): `table.grow $t`
                // + `table.set $t` in a proxy body pass through
                // `wasm_runtime_call_wasm`, which DOES do the
                // obj2ref conversion on host-supplied externref args
                // before the guest observes them.  Reversing with
                // `wasm_externref_ref2obj` here restores the original
                // host-supplied u64 slot id for round-trip identity.
                if tbl.elems.is_null() {
                    return Ok(Value::ExternRef(None));
                }
                // SAFETY: tbl.elems is a uintptr_t[] valid for
                // `tbl.cur_size` slots; index bounds-checked above.
                let elems_u64 = tbl.elems.cast::<u64>();
                let raw = unsafe { *elems_u64.add(index as usize) };
                let externref_idx = raw as u32;
                if externref_idx == u32::MAX {
                    return Ok(Value::ExternRef(None));
                }
                let mut obj_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
                // SAFETY: extern C; ref2obj is process-global.
                let ok = unsafe {
                    wamr_sys::wasm_externref_ref2obj(externref_idx, &raw mut obj_ptr)
                };
                if !ok || obj_ptr.is_null() {
                    Ok(Value::ExternRef(None))
                } else {
                    Ok(Value::ExternRef(Some(obj_ptr as u64)))
                }
            }
            _ => Err(unsupported(
                "table_get: element kind other than funcref / externref is not wired — \
                 GC ref types would need generalized upstream accessors that don't \
                 exist yet.  See ffi::upstream_status::TABLE_GET.",
            )),
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn table_get(&self, _t: TableHandle, _index: u32) -> Result<Value, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; table_get requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn table_set(&self, t: TableHandle, index: u32, v: Value) -> Result<(), Error> {
        // ADR-016 routing — mirror of table_grow.  Same-table
        // reprojection path uses `_set_at_`; null path uses
        // `_set_funcref_` with the `-1` sentinel.
        let (
            set_proxy,
            set_at_proxy,
            set_externref_proxy,
            set_externref_val_proxy,
            target_table,
            export_name,
        ) = {
            let tables = self.tables.borrow();
            let tr = tables.tables.get(t)?;
            (
                tr.set_proxy,
                tr.set_at_proxy,
                tr.set_externref_proxy,
                tr.set_externref_val_proxy,
                t,
                tr.export_name.clone(),
            )
        };
        enum Route {
            NullOrSameTable {
                proxy: FuncHandle,
                value_arg: i32,
            },
            SameTableAt {
                proxy: FuncHandle,
                src_slot: u32,
            },
            ExternrefNull {
                proxy: FuncHandle,
            },
            ExternrefVal {
                proxy: FuncHandle,
                value: Value,
            },
        }
        let route = match v {
            Value::FuncRef(None) => {
                let Some(proxy) = set_proxy else {
                    return Err(unsupported(&format!(
                        "table_set is a WAMR-DESIGN limitation.  The guest does not \
                         export the ADR-016 proxy \
                         `__wasmcm_proxy__table_set_funcref__{export_name}` — apply \
                         `inject_wamr_proxies(bytes)` before `WamrEngine::compile` or \
                         add the export by hand.  See ADR-016 and \
                         ffi::upstream_status::TABLE_SET.",
                    )));
                };
                Route::NullOrSameTable {
                    proxy,
                    value_arg: proxy_inject::NULL_FUNCREF_SENTINEL,
                }
            }
            Value::FuncRef(Some(fh)) => {
                let origin = {
                    let tables = self.tables.borrow();
                    match tables.funcs.get(fh)? {
                        WamrFunctionRef::Sdk { origin, .. } => *origin,
                        WamrFunctionRef::Callback { .. } => None,
                    }
                };
                match origin {
                    Some(origin) if origin.source_table == target_table => {
                        let Some(proxy) = set_at_proxy else {
                            return Err(unsupported(&format!(
                                "table_set with non-null value needs the ADR-016 \
                                 `__wasmcm_proxy__table_set_at__{export_name}` proxy — \
                                 apply `inject_wamr_proxies(bytes)` before \
                                 `WamrEngine::compile` (proxy quartet added post-a77088c).",
                            )));
                        };
                        Route::SameTableAt {
                            proxy,
                            src_slot: origin.source_index,
                        }
                    }
                    _ => {
                        return Err(unsupported(
                            "table_set with a non-null FuncRef value requires the \
                             FuncHandle to originate from `table_get` on the SAME table — \
                             cross-table + create_host_func-minted FuncHandles have no \
                             guest-visible src_slot the ADR-016 `_set_at_` proxy can \
                             reference.  See ADR-016 §6.",
                        ));
                    }
                }
            }
            Value::ExternRef(None) => {
                let Some(proxy) = set_externref_proxy else {
                    return Err(unsupported(&format!(
                        "table_set with a null externref value needs the ADR-016 \
                         `__wasmcm_proxy__table_set_externref__{export_name}` proxy — \
                         apply `inject_wamr_proxies(bytes)` before `WamrEngine::compile` \
                         (proxy pair added for externref-typed tables post-db27a19).",
                    )));
                };
                Route::ExternrefNull { proxy }
            }
            Value::ExternRef(Some(_)) => {
                let Some(proxy) = set_externref_val_proxy else {
                    return Err(unsupported(&format!(
                        "table_set with a non-null externref value needs the ADR-016 \
                         `__wasmcm_proxy__table_set_externref_val__{export_name}` proxy \
                         — apply `inject_wamr_proxies(bytes)` before \
                         `WamrEngine::compile` (val-proxy pair added post-dced49d).",
                    )));
                };
                Route::ExternrefVal { proxy, value: v }
            }
            other => {
                return Err(Error::Invalid(format!(
                    "table_set value must be a FuncRef or ExternRef; got {other:?}"
                )));
            }
        };
        let index_arg = Value::I32(index as i32);
        let (proxy, args): (FuncHandle, Vec<Value>) = match route {
            Route::NullOrSameTable { proxy, value_arg } => {
                (proxy, vec![index_arg, Value::I32(value_arg)])
            }
            Route::SameTableAt { proxy, src_slot } => {
                (proxy, vec![index_arg, Value::I32(src_slot as i32)])
            }
            Route::ExternrefNull { proxy } => (proxy, vec![index_arg]),
            Route::ExternrefVal { proxy, value } => (proxy, vec![index_arg, value]),
        };
        let results = self.call(proxy, &args)?;
        if !results.is_empty() {
            return Err(Error::Invalid(format!(
                "ADR-016 table.set proxy returned unexpected result: {results:?}"
            )));
        }
        Ok(())
    }

    #[cfg(not(feature = "wamr"))]
    fn table_set(&self, _t: TableHandle, _index: u32, _v: Value) -> Result<(), Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; table_set requires the WAMR SDK \
             plus (per ADR-016) a guest-exported \
             `__wasmcm_proxy__table_set_funcref__<name>` function.  See \
             docs/wamr-table-mutation-upstream-gap.md and \
             ffi::upstream_status::TABLE_SET.",
        ))
    }

    // -------------------- Globals --------------------

    #[cfg(feature = "wamr")]
    fn global_type_of(&self, g: GlobalHandle) -> GlobalType {
        // v1.1.0 unlock: read the exported global's kind + mutability
        // via `wasm_runtime_get_export_global_inst` on demand.
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let Ok(r) = tables.globals.get(g) else {
                return GlobalType { content: ValType::I32, mutable: false };
            };
            let Ok(c) = std::ffi::CString::new(r.export_name.as_bytes()) else {
                return GlobalType { content: ValType::I32, mutable: false };
            };
            (r.instance_ptr, c)
        };
        let mut gi: wamr_sys::wasm_global_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_global_inst(instance_ptr, name_c.as_ptr(), &mut gi)
        };
        if !ok {
            return GlobalType { content: ValType::I32, mutable: false };
        }
        let content = match u32::from(gi.kind) {
            wamr_sys::wasm_valkind_enum_WASM_I64 => ValType::I64,
            wamr_sys::wasm_valkind_enum_WASM_F32 => ValType::F32,
            wamr_sys::wasm_valkind_enum_WASM_F64 => ValType::F64,
            4 => ValType::V128,
            wamr_sys::wasm_valkind_enum_WASM_FUNCREF => ValType::FuncRef,
            k if k == 128 => ValType::ExternRef,
            _ => ValType::I32,
        };
        GlobalType {
            content,
            mutable: gi.is_mutable,
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn global_type_of(&self, _g: GlobalHandle) -> GlobalType {
        GlobalType { content: ValType::I32, mutable: false }
    }

    #[cfg(feature = "wamr")]
    fn global_get(&self, g: GlobalHandle) -> Value {
        // v1.1.0 unlock: read `global_data` through the pointer WAMR
        // hands out.  For i32/i64/f32/f64 this is a plain reinterpret;
        // v128 / funcref / externref use larger reads not wired today.
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let Ok(r) = tables.globals.get(g) else { return Value::I32(0) };
            let Ok(c) = std::ffi::CString::new(r.export_name.as_bytes()) else {
                return Value::I32(0);
            };
            (r.instance_ptr, c)
        };
        let mut gi: wamr_sys::wasm_global_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_global_inst(instance_ptr, name_c.as_ptr(), &mut gi)
        };
        if !ok || gi.global_data.is_null() {
            return Value::I32(0);
        }
        // SAFETY: WAMR guarantees `global_data` points at a live
        // slot sized appropriately for `kind`.
        unsafe {
            match u32::from(gi.kind) {
                wamr_sys::wasm_valkind_enum_WASM_I64 => {
                    Value::I64(*(gi.global_data as *const i64))
                }
                wamr_sys::wasm_valkind_enum_WASM_F32 => {
                    Value::F32(*(gi.global_data as *const f32))
                }
                wamr_sys::wasm_valkind_enum_WASM_F64 => {
                    Value::F64(*(gi.global_data as *const f64))
                }
                _ => Value::I32(*(gi.global_data as *const i32)),
            }
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn global_get(&self, _g: GlobalHandle) -> Value {
        Value::I32(0)
    }

    #[cfg(feature = "wamr")]
    fn global_set(&self, g: GlobalHandle, v: Value) -> Result<(), Error> {
        // v1.1.0 unlock: same lookup as global_get, then a direct
        // write to `global_data`.  WAMR does NOT expose a
        // `wasm_global_set` helper at any version — the intended
        // embedder path IS direct-struct mutation via `global_data`.
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let r = tables.globals.get(g)?;
            let c = std::ffi::CString::new(r.export_name.as_bytes()).map_err(|e| {
                Error::Invalid(format!("global export name: {e}"))
            })?;
            (r.instance_ptr, c)
        };
        let mut gi: wamr_sys::wasm_global_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_global_inst(instance_ptr, name_c.as_ptr(), &mut gi)
        };
        if !ok || gi.global_data.is_null() {
            return Err(Error::InvalidHandle);
        }
        if !gi.is_mutable {
            return Err(Error::Invalid("global_set: immutable global".to_string()));
        }
        // SAFETY: write matches the declared kind.
        unsafe {
            match (u32::from(gi.kind), v) {
                (wamr_sys::wasm_valkind_enum_WASM_I64, Value::I64(x)) => {
                    *(gi.global_data as *mut i64) = x;
                }
                (wamr_sys::wasm_valkind_enum_WASM_F32, Value::F32(x)) => {
                    *(gi.global_data as *mut f32) = x;
                }
                (wamr_sys::wasm_valkind_enum_WASM_F64, Value::F64(x)) => {
                    *(gi.global_data as *mut f64) = x;
                }
                (k, Value::I32(x))
                    if k != wamr_sys::wasm_valkind_enum_WASM_I64
                        && k != wamr_sys::wasm_valkind_enum_WASM_F32
                        && k != wamr_sys::wasm_valkind_enum_WASM_F64 =>
                {
                    *(gi.global_data as *mut i32) = x;
                }
                (k, v) => {
                    return Err(unsupported(&format!(
                        "global_set: kind={k} value={v:?} — only i32/i64/f32/f64 wired"
                    )));
                }
            }
        }
        Ok(())
    }

    #[cfg(not(feature = "wamr"))]
    fn global_set(&self, _g: GlobalHandle, _v: Value) -> Result<(), Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; global_set requires the WAMR SDK.",
        ))
    }
}

// ---------------------------------------------------------------------------
// Drop — unregister every native-symbol batch this engine handed to
// WAMR so the process-global native-symbol table can reclaim the
// entries.  Without this, engines created / dropped repeatedly (as
// happens in the test suite) accumulate stale (module_name, symbols_ptr)
// registrations, each of which pins a `RegisteredNativesBatch` worth of
// heap and blocks future engines from registering under overlapping
// symbols.  See `RegisteredNativesBatch` above for the ownership story.
// ---------------------------------------------------------------------------

#[cfg(feature = "wamr")]
impl Drop for WamrEngine {
    fn drop(&mut self) {
        // Take the whole vector out so we own each batch mutably for the
        // unregister call (WAMR's API wants a mutable NativeSymbol ptr
        // even though it doesn't write through it).
        let batches = self.registered_natives.get_mut();
        for batch in batches.drain(..) {
            // SAFETY: `module_name` and `symbols` are still alive
            // through the batch value we hold; both pointers are the
            // exact ones handed to `wasm_runtime_register_natives_raw`
            // in `instantiate` (WAMR looks up by pointer equality).
            // A false return means WAMR already dropped the entry
            // (e.g. runtime shut down out-of-order); we can't do
            // anything about it — best-effort cleanup is the point.
            let module_name_ptr = batch.module_name.as_ptr();
            // Reconstruct a mutable slice view without moving the Box.
            let mut symbols = batch.symbols;
            let _ = unsafe {
                wamr_sys::wasm_runtime_unregister_natives(
                    module_name_ptr,
                    symbols.as_mut_ptr(),
                )
            };
            // `symbols`, `batch.symbol_names`, `batch.signatures`, and
            // `batch.module_name` drop here — after WAMR has released
            // its references.
        }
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

/// Unit-level assertions for the trampoline signature-letter mapping.
/// End-to-end coverage in `tests/smoke.rs` needs WAMR to actually
/// compile a matching module — WAMR's default build does NOT enable
/// SIMD, so a `(param v128)` module fails to load and the trampoline
/// path stays unreachable via the smoke route.  Testing the sig-letter
/// refusal at this layer keeps the WAMR-GAP behaviour locked in.
#[cfg(all(test, feature = "wamr"))]
mod trampoline_sig_letter_tests {
    use super::wamr_sig_letter;
    use wasmcm_host_api::{Error, ValType};

    #[test]
    fn wamr_sig_letter_refuses_v128_with_wamr_gap_diagnostic() {
        match wamr_sig_letter(ValType::V128) {
            Err(Error::UnsupportedFeature(msg)) => {
                assert!(msg.contains("v128"), "diagnostic should name v128: {msg}");
                assert!(
                    msg.contains("WAMR") || msg.contains("wasm_native.c"),
                    "diagnostic should name the WAMR gap or source file: {msg}"
                );
            }
            other => panic!("expected UnsupportedFeature for v128 sig letter, got {other:?}"),
        }
    }

    #[test]
    fn wamr_sig_letter_wires_numeric_and_ref_kinds() {
        assert_eq!(wamr_sig_letter(ValType::I32).unwrap(), 'i');
        assert_eq!(wamr_sig_letter(ValType::I64).unwrap(), 'I');
        assert_eq!(wamr_sig_letter(ValType::F32).unwrap(), 'f');
        assert_eq!(wamr_sig_letter(ValType::F64).unwrap(), 'F');
        // FuncRef rides as i32 at the raw-natives ABI.
        assert_eq!(wamr_sig_letter(ValType::FuncRef).unwrap(), 'i');
        // ExternRef uses WAMR's dedicated 'r' letter.
        assert_eq!(wamr_sig_letter(ValType::ExternRef).unwrap(), 'r');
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
