//! Guest→host callback trampoline (Blocker-2) and its per-call
//! caller-mediated [`HostEngine`] view (ADR-015 D-3), plus the small
//! WAMR-facing helpers both need.
//!
//! Extracted mechanically from the crate root by the sibling-split
//! refactor (see `refactor(wamr-cm): extract src/trampoline.rs from
//! lib`) — every item retains its original visibility and gating.

#![cfg(feature = "wamr")]

use wasmcm_host_api::engine::{HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
use wasmcm_host_api::{
    EngineCapabilities, Error, ExternImport, ExternalType, FuncHandle, FuncType, GlobalHandle,
    GlobalType, HostEngine, ImportKey, InstanceHandle, MemoryHandle, MemoryType, ModuleHandle,
    TableHandle, TableType, ValType, Value,
};

use crate::{ffi, ffi_to_engine_err, unsupported, WamrEngine};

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
thread_local! {
    pub(crate) static ENGINE_TLS: core::cell::Cell<*const WamrEngine> =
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
#[allow(unsafe_code)]
pub(crate) extern "C" fn wamr_dispatch_trampoline(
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
    //
    // Symmetric CrossModuleTrampoline arm (2026-09-26 — resolves the
    // roadmap-post-second-adapter friction-ledger entry
    // "wamr-cm-host doesn't wire cross-module CoreFunc imports"):
    // when one core module's export is bound as another's import via
    // `ExternBinding::CoreFunc(fh)` where fh resolves to
    // `WamrFunctionRef::Sdk`, the trampoline routes here to invoke
    // `wasm_runtime_call_wasm` on the source func_inst.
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
    } else if let Some(source_handle) = entry.cross_module_source() {
        if std::env::var("WASMOS_WAMR_XMOD_TRACE").is_ok() {
            eprintln!(
                "[wamr-cm dispatch] xmod slot={slot} source_handle={source_handle:?} args={host_args:?}"
            );
        }
        engine.call_cross_module_source(source_handle, &host_args)
    } else {
        if std::env::var("WASMOS_WAMR_XMOD_TRACE").is_ok() {
            eprintln!(
                "[wamr-cm dispatch] callback slot={slot} args={host_args:?}"
            );
        }
        engine
            .callback_table
            .dispatch(slot, &caller_view, &host_args)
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
struct WamrCallerEngine<'e> {
    exec_env: wamr_sys::wasm_exec_env_t,
    engine: &'e WamrEngine,
}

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
pub(crate) fn wamr_signature_of(ty: &FuncType) -> Result<std::ffi::CString, Error> {
    let mut s = String::with_capacity(2 + ty.params.len() + ty.results.len());
    s.push('(');
    for p in &ty.params {
        s.push(wamr_sig_letter(*p)?);
    }
    s.push(')');
    for r in &ty.results {
        s.push(wamr_sig_letter(*r)?);
    }
    std::ffi::CString::new(s)
        .map_err(|e| Error::Invalid(format!("wamr_signature_of: CString conversion failed: {e}")))
}

/// Convert `ffi::reflection::ValKind` (wamr-side) to ADR-014 `ValType`.
///
/// Used by `HostEngine::func_type_of` to translate the raw
/// `wasm_valkind_t` bytes wamr-sys hands back into the trait-facing
/// value types.  Mirrors the `decode_valkind` inline in
/// `ffi::reflection` but on the outer type surface.
pub(crate) fn valkind_to_valtype(k: ffi::reflection::ValKind) -> ValType {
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

/// Unit-level assertions for the trampoline signature-letter mapping.
/// End-to-end coverage in `tests/smoke.rs` needs WAMR to actually
/// compile a matching module — WAMR's default build does NOT enable
/// SIMD, so a `(param v128)` module fails to load and the trampoline
/// path stays unreachable via the smoke route.  Testing the sig-letter
/// refusal at this layer keeps the WAMR-GAP behaviour locked in.
#[cfg(test)]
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
