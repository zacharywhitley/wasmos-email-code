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
struct GlobalRuntime(wamr_rust_sdk::runtime::Runtime);
#[cfg(feature = "wamr")]
unsafe impl Sync for GlobalRuntime {}
#[cfg(feature = "wamr")]
unsafe impl Send for GlobalRuntime {}

#[cfg(feature = "wamr")]
static GLOBAL_RUNTIME: OnceLock<GlobalRuntime> = OnceLock::new();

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
fn ensure_thread_env() {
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
    inner: wamr_rust_sdk::module::Module,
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
    inner: wamr_rust_sdk::instance::Instance,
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
    inner: wamr_rust_sdk::function::Function,
    /// Raw pointer to the module instance this function was resolved
    /// from. Copied at find_export time so Function::call doesn't
    /// need to look up the instance separately — the WIT signature
    /// doesn't thread the instance through.
    ///
    /// Sound because WAMR module-instance pointers are stable for the
    /// lifetime of the instance, and the instance IS kept alive in
    /// the resource table until adapter-wamr's InstanceRes drops.
    inst_ptr: *mut core::ffi::c_void,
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
/// Matches the shape of `wasmos_runtime::HostState` — a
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
// runtime.wit — WAMR runtime lifecycle
// -----------------------------------------------------------------------------

/// Portable mirror of `host:wamr/runtime.exec-mode`.
///
/// wamr-rust-sdk 1.0 only exposes two RunningMode values —
/// `Mode_Interp` and `Mode_LLVM_JIT`. `FastInterp` maps to
/// interpreter (WAMR's fast-interp is a compile-time build flag,
/// not runtime-selectable). `Aot` also maps to interpreter — AoT
/// bytes are produced by `wamrc` and loaded via `Module::from_vec`,
/// which auto-detects the format; the SDK doesn't need a mode
/// switch for that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    Interpreter,
    FastInterp,
    Aot,
    Jit,
}

/// Ensure the global WAMR runtime is initialized and return a fresh
/// handle. Multiple calls return the same underlying runtime.
///
/// The first call establishes the mode/heap/stack settings; later
/// calls receive different arguments but keep the runtime that's
/// already been built (WAMR does not allow reconfiguring a running
/// runtime). A future refinement could error on incompatible
/// re-configuration; MVP just accepts the drift.
pub fn runtime_new(exec_mode: ExecMode, heap: Option<u32>, stack: Option<u32>) -> WamrRuntime {
    #[cfg(feature = "wamr")]
    {
        ensure_thread_env();
        GLOBAL_RUNTIME.get_or_init(|| {
            let mut b = wamr_rust_sdk::runtime::Runtime::builder().use_system_allocator();
            b = match exec_mode {
                ExecMode::Interpreter | ExecMode::FastInterp | ExecMode::Aot => {
                    b.run_as_interpreter()
                }
                ExecMode::Jit => b.run_as_llvm_jit(3, 3),
            };
            let _ = (heap, stack);
            GlobalRuntime(b.build().expect("wamr runtime build"))
        });
        WamrRuntime { _private: () }
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (exec_mode, heap, stack);
        todo!("WAMR skeleton: enable --features wamr for the real body");
    }
}

// -----------------------------------------------------------------------------
// module.wit — compile
// -----------------------------------------------------------------------------

/// Load bytes as a WAMR module. Detects wasm vs AoT automatically.
///
/// Also drains any pending deferred native-symbol registrations into WAMR
/// before loading — WAMR looks up native imports at instantiation time,
/// and this is the last safe window to add them. See the
/// `deferred_natives` module.
pub fn module_from_bytes(
    _runtime: &WamrRuntime,
    bytes: &[u8],
    name: Option<&str>,
) -> Result<WamrModule, WamrError> {
    // Drain BEFORE the WAMR feature branch so the state-machine tick fires
    // in skeleton mode too (register_after_drain must still Err in tests
    // that don't have --features wamr wired up).
    deferred_natives::drain_into_wamr();
    #[cfg(feature = "wamr")]
    {
        ensure_thread_env();
        let rt = &GLOBAL_RUNTIME
            .get()
            .expect("runtime_new must run before module_from_bytes")
            .0;
        let n = name.unwrap_or("module");
        let m = wamr_rust_sdk::module::Module::from_buf(rt, bytes, n).map_err(map_err)?;
        Ok(WamrModule { inner: m })
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (bytes, name);
        todo!("WAMR skeleton: enable --features wamr for the real body");
    }
}

/// Enumerate export names for a loaded module.
///
/// wamr-rust-sdk 1.0's `module::Module` doesn't expose an export
/// iterator, but the underlying `wamr-sys` bindgen'd crate DOES expose
/// the raw WAMR C API — `wasm_runtime_get_export_count` +
/// `wasm_runtime_get_export_type`. We walk that pair here directly,
/// using the raw `wasm_module_t` handle via `Module::get_inner_module`.
pub fn module_export_names(_module: &WamrModule) -> Vec<String> {
    #[cfg(feature = "wamr")]
    {
        ensure_thread_env();
        let mod_ptr = _module.inner.get_inner_module();
        let count = unsafe { wamr_sys::wasm_runtime_get_export_count(mod_ptr) };
        // Docstring: "the number of exports (zero for none), or -1 for failure"
        if count <= 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            // The WAMR call writes into an out-param; `MaybeUninit` avoids
            // needing bindgen's `Default` (present, but explicit is safer).
            let mut et = std::mem::MaybeUninit::<wamr_sys::wasm_export_type>::zeroed();
            unsafe {
                wamr_sys::wasm_runtime_get_export_type(mod_ptr, i, et.as_mut_ptr());
                let et = et.assume_init();
                if !et.name.is_null() {
                    let s = std::ffi::CStr::from_ptr(et.name);
                    out.push(s.to_string_lossy().into_owned());
                }
            }
        }
        out
    }
    #[cfg(not(feature = "wamr"))]
    {
        // Skeleton mode has no module contents to walk. An empty list is
        // graceful — callers that need this must enable --features wamr.
        Vec::new()
    }
}

/// Enumerate import names for a loaded module, formatted as
/// `"module/field"`. Walks the raw WAMR C API — same shape as
/// `module_export_names` — because wamr-rust-sdk 1.0 doesn't expose
/// import introspection.
pub fn module_import_names(_module: &WamrModule) -> Vec<String> {
    #[cfg(feature = "wamr")]
    {
        ensure_thread_env();
        let mod_ptr = _module.inner.get_inner_module();
        let count = unsafe { wamr_sys::wasm_runtime_get_import_count(mod_ptr) };
        if count <= 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let mut it = std::mem::MaybeUninit::<wamr_sys::wasm_import_type>::zeroed();
            unsafe {
                wamr_sys::wasm_runtime_get_import_type(mod_ptr, i, it.as_mut_ptr());
                let it = it.assume_init();
                let mod_s = if it.module_name.is_null() {
                    String::new()
                } else {
                    std::ffi::CStr::from_ptr(it.module_name)
                        .to_string_lossy()
                        .into_owned()
                };
                let fld_s = if it.name.is_null() {
                    String::new()
                } else {
                    std::ffi::CStr::from_ptr(it.name).to_string_lossy().into_owned()
                };
                out.push(format!("{mod_s}/{fld_s}"));
            }
        }
        out
    }
    #[cfg(not(feature = "wamr"))]
    {
        Vec::new()
    }
}

// -----------------------------------------------------------------------------
// instance.wit — instantiate + call
// -----------------------------------------------------------------------------

/// Instantiate a module. `stack_size` in bytes; None → 65536 default.
pub fn instance_new(
    _runtime: &WamrRuntime,
    module: &WamrModule,
    stack_size: Option<u32>,
) -> Result<WamrInstance, WamrError> {
    // Belt-and-suspenders: module_from_bytes already drains, but a caller
    // that constructed a WamrModule some other way (or added a native
    // symbol between load and instantiate) still gets the registrations
    // in before WAMR's import-link check runs.
    deferred_natives::drain_into_wamr();
    #[cfg(feature = "wamr")]
    {
        ensure_thread_env();
        let rt = &GLOBAL_RUNTIME
            .get()
            .expect("runtime_new must run before instance_new")
            .0;
        let stack = stack_size.unwrap_or(65536);
        let inst = wamr_rust_sdk::instance::Instance::new(rt, &module.inner, stack)
            .map_err(map_err)?;
        Ok(WamrInstance { inner: inst })
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (module, stack_size);
        todo!("WAMR skeleton: enable --features wamr for the real body");
    }
}

/// Look up an exported function by name. `None` if not found.
pub fn instance_find_export(instance: &WamrInstance, name: &str) -> Option<WamrFunction> {
    #[cfg(feature = "wamr")]
    {
        ensure_thread_env();
        wamr_rust_sdk::function::Function::find_export_func(&instance.inner, name)
            .ok()
            .map(|inner| WamrFunction {
                inner,
                inst_ptr: instance.inner.get_inner_instance() as *mut _,
            })
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (instance, name);
        todo!("WAMR skeleton: enable --features wamr for the real body");
    }
}

/// Invoke a resolved function.
pub fn function_call(
    function: &WamrFunction,
    _instance: &WamrInstance,
    args: &[WamrValue],
) -> Result<Vec<WamrValue>, WamrError> {
    #[cfg(feature = "wamr")]
    {
        ensure_thread_env();
        // Direct FFI. Skip wamr-rust-sdk::Function::call because it
        // requires a &Instance; we may not have a reliable
        // &WamrInstance at hand (WIT contract for Function.call
        // doesn't thread the instance through). Use the raw
        // instance pointer stashed at find-export time.
        let mut argv: Vec<u32> = Vec::with_capacity(args.len() * 2 + 4);
        for a in args {
            match a {
                WamrValue::I32(x) => argv.push(*x as u32),
                WamrValue::F32(x) => argv.push(x.to_bits()),
                WamrValue::I64(x) => {
                    let bits = *x as u64;
                    argv.push(bits as u32);
                    argv.push((bits >> 32) as u32);
                }
                WamrValue::F64(x) => {
                    let bits = x.to_bits();
                    argv.push(bits as u32);
                    argv.push((bits >> 32) as u32);
                }
                // `Bytes` / `String` are dispatch-callback shapes only —
                // the trampoline copies out of guest memory into them
                // BEFORE handing off to the host closure. Going the
                // other way (host → guest) would require allocating
                // linear memory from the guest side, which this
                // primitive-call path does not do; callers who need to
                // pass buffers into a guest function must allocate
                // themselves and hand back a `(I32 offset, I32 len)`
                // pair.
                WamrValue::Bytes(_) | WamrValue::String(_) => {
                    return Err(WamrError {
                        message:
                            "function_call: Bytes/String args are not supported for wasm \
                             invocation — allocate guest memory yourself and pass I32 \
                             offset+len primitives (only the host-callback dispatch \
                             trampoline decodes these variants)"
                                .into(),
                        code: None,
                    });
                }
            }
        }
        while argv.len() < 4 {
            argv.push(0);
        }
        let ok = unsafe {
            let exec_env =
                wamr_sys::wasm_runtime_get_exec_env_singleton(function.inst_ptr as _);
            if exec_env.is_null() {
                return Err(WamrError {
                    message: "wasm_runtime_get_exec_env_singleton returned NULL".into(),
                    code: None,
                });
            }
            wamr_sys::wasm_runtime_call_wasm(
                exec_env,
                function.inner_raw(),
                args.len() as u32,
                argv.as_mut_ptr(),
            )
        };
        if !ok {
            let msg = unsafe {
                let exc = wamr_sys::wasm_runtime_get_exception(function.inst_ptr as _);
                if exc.is_null() {
                    "unknown WAMR exception".to_string()
                } else {
                    std::ffi::CStr::from_ptr(exc).to_string_lossy().into_owned()
                }
            };
            // WASI proc_exit path: WAMR raises "Exception: wasi proc
            // exit" and stashes the exit code on the wasi_ctx. Clear
            // the exception and return the code as an i32 — the CLI's
            // run.exec surface expects an exit code back from run /
            // _start anyway, and this preserves the guest's chosen
            // status instead of dropping it into an internal error.
            if msg.contains("wasi proc exit") {
                let code = unsafe {
                    wamr_sys::wasm_runtime_get_wasi_exit_code(function.inst_ptr as _)
                };
                unsafe {
                    wamr_sys::wasm_runtime_clear_exception(function.inst_ptr as _);
                }
                return Ok(vec![WamrValue::I32(code as i32)]);
            }
            return Err(WamrError { message: msg, code: None });
        }
        // Decode results per WAMR's result-type reflection. Each
        // result claims 1 or 2 argv u32 slots depending on width:
        //   - I32 / F32 → 1 slot
        //   - I64 / F64 → 2 slots (low, high)
        // The argv buffer was populated in-place by
        // wasm_runtime_call_wasm — args and returns share it. Slots
        // are consumed sequentially from index 0.
        let result_count = unsafe {
            wamr_sys::wasm_func_get_result_count(
                function.inner_raw(),
                function.inst_ptr as _,
            )
        };
        if result_count == 0 {
            return Ok(Vec::new());
        }
        // Widen argv if needed for wide returns (u64/f64 need 2 slots).
        // A conservative upper bound is 2 slots per result.
        while argv.len() < result_count as usize * 2 {
            argv.push(0);
        }
        let mut types: Vec<wamr_sys::wasm_valkind_t> = vec![0; result_count as usize];
        unsafe {
            wamr_sys::wasm_func_get_result_types(
                function.inner_raw(),
                function.inst_ptr as _,
                types.as_mut_ptr(),
            );
        }
        let mut out = Vec::with_capacity(result_count as usize);
        let mut slot = 0usize;
        for t in &types {
            let v = match *t as u32 {
                wamr_sys::wasm_valkind_enum_WASM_I32 => {
                    let x = argv[slot] as i32;
                    slot += 1;
                    WamrValue::I32(x)
                }
                wamr_sys::wasm_valkind_enum_WASM_F32 => {
                    let x = f32::from_bits(argv[slot]);
                    slot += 1;
                    WamrValue::F32(x)
                }
                wamr_sys::wasm_valkind_enum_WASM_I64 => {
                    let lo = argv[slot] as u64;
                    let hi = argv[slot + 1] as u64;
                    slot += 2;
                    WamrValue::I64(((hi << 32) | lo) as i64)
                }
                wamr_sys::wasm_valkind_enum_WASM_F64 => {
                    let lo = argv[slot] as u64;
                    let hi = argv[slot + 1] as u64;
                    slot += 2;
                    WamrValue::F64(f64::from_bits((hi << 32) | lo))
                }
                other => {
                    return Err(WamrError {
                        message: format!("unsupported WAMR result valkind: {other}"),
                        code: None,
                    });
                }
            };
            out.push(v);
        }
        Ok(out)
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (function, _instance, args);
        todo!("WAMR skeleton: enable --features wamr for the real body");
    }
}

#[cfg(feature = "wamr")]
impl WamrFunction {
    /// Reinterpret the wamr-rust-sdk Function wrapper as its raw
    /// wasm_function_inst_t pointer. Function keeps that field
    /// private; sidestep by pointer cast, guarded by size assertion.
    fn inner_raw(&self) -> wamr_sys::wasm_function_inst_t {
        const _: () = assert!(
            core::mem::size_of::<wamr_rust_sdk::function::Function>()
                == core::mem::size_of::<wamr_sys::wasm_function_inst_t>()
        );
        unsafe { *(&self.inner as *const _ as *const wamr_sys::wasm_function_inst_t) }
    }
}


/// Portable value mirror. Wire-compatible with the WIT `types.value`
/// variant for the four primitive variants; the `Bytes` and `String`
/// variants extend the shape for host-callback dispatch (the trampoline
/// decodes WAMR sig codes `*~` and `$` into these) and have no WIT
/// counterpart — the WIT `types.value` still only carries primitives.
///
/// **Owned** payloads: the trampoline copies out of linear memory before
/// invoking the closure, so callbacks can outlive the exec_env frame and
/// keep the `'static + Send + Sync` bound on the dispatch closure. A
/// zero-copy borrowed variant can be added later if a caller shows up
/// that needs it; owned is safer and simpler for the first landing.
///
/// No longer `Copy` — `Vec<u8>` / `String` payloads are heap-owned. All
/// prior `match *v` / `let v = *arg` patterns must switch to borrow-form
/// (`match v` with `&WamrValue::…` arms). The four primitives stay
/// cheaply `Clone`.
#[derive(Debug, Clone, PartialEq)]
pub enum WamrValue {
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    /// Byte slice copied out of guest linear memory. Produced by the
    /// dispatch trampoline for the paired `*~` WAMR sig code (pointer
    /// plus length). Not accepted as an argument to `function_call` —
    /// the guest side has to allocate memory itself and pass an
    /// offset+length pair as two `I32`s.
    Bytes(Vec<u8>),
    /// Null-terminated string copied out of guest linear memory.
    /// Produced by the dispatch trampoline for the `$` WAMR sig code.
    /// Same asymmetry as `Bytes`: not accepted by `function_call`.
    /// Uses `String::from_utf8_lossy` semantics under the hood —
    /// non-UTF-8 bytes become U+FFFD rather than trapping the guest.
    String(String),
}

// -----------------------------------------------------------------------------
// native-symbols.wit — register host functions
//
// Design: WAMR's `wasm_runtime_register_natives` must be called BEFORE any
// module gets instantiated (imports are resolved at instantiate-time). But
// the WIT surface for `native-symbols.register` is invoked whenever the
// adapter feels like it — potentially before OR after the first module
// load. To reconcile the two, registrations are staged in a process-global
// pending list and drained into WAMR the first time `module_from_bytes`
// (or the belt-and-suspenders drain in `instance_new`) fires. After drain,
// further registration attempts return `Err` — silently dropping them
// would let guests reference symbols that were never actually registered,
// and produce a much more confusing "unlinked import" error at
// instantiate-time.
//
// Why process-global (not a field on `WamrRuntime`): the underlying
// `wamr_rust_sdk::Runtime` is itself a process singleton (see
// `GLOBAL_RUNTIME`). Registrations apply to that singleton and are
// therefore process-scoped by construction. Putting the pending store on
// `WamrRuntime` (which contains no state and is duplicable) would only
// muddy that.
// -----------------------------------------------------------------------------

/// Register a native symbol. Enqueues into the deferred store; the real
/// `wasm_runtime_register_natives_raw` call fires at the first
/// `module_from_bytes` / `instance_new`. Errors out if that drain has
/// already happened — WAMR does not support registering natives after
/// instantiation.
///
/// **Two-step contract** — `native_symbol_register` only enqueues the
/// SYMBOL so WAMR's import-link check passes at instantiate time. Actual
/// call dispatch requires a matching entry in the dispatch table keyed
/// by `callback` — install one via [`dispatch_install`] (or use
/// [`native_symbol_register_with_dispatch`] to do both atomically). If a
/// guest calls a registered symbol that has no dispatch entry, the
/// trampoline sets a WAMR exception ("no dispatch entry for CallbackId
/// …") — the instance traps with that message; nothing corrupts.
pub fn native_symbol_register(
    _runtime: &WamrRuntime,
    module_name: &str,
    function_name: &str,
    signature: NativeSignature,
    callback: CallbackId,
) -> Result<(), WamrError> {
    deferred_natives::register(module_name, function_name, signature, callback)
}

/// One-call variant of [`native_symbol_register`] that ALSO installs a
/// host closure into the dispatch table keyed by `callback` — the
/// natural surface for pure-Rust embedders who own the closure at
/// registration time.
///
/// Order: dispatch entry FIRST, then symbol registration. If symbol
/// registration errors (e.g. registration after drain), the dispatch
/// entry is rolled back so callers don't get a stale mapping.
///
/// `closure` receives args decoded from WAMR per the registered
/// signature and returns a values vec matching the result types. A
/// single result (per Wasm 1.0 core) is written back; multi-return
/// results are truncated to the first.
pub fn native_symbol_register_with_dispatch<F>(
    runtime: &WamrRuntime,
    module_name: &str,
    function_name: &str,
    signature: NativeSignature,
    callback: CallbackId,
    closure: F,
) -> Result<(), WamrError>
where
    F: Fn(&[WamrValue]) -> Result<Vec<WamrValue>, WamrError> + Send + Sync + 'static,
{
    dispatch::install(callback, signature.clone(), std::sync::Arc::new(closure));
    match native_symbol_register(runtime, module_name, function_name, signature, callback) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Roll back the dispatch entry so a caller who retried with a
            // different id / rebuilt state doesn't see a stale map.
            dispatch::remove(callback);
            Err(e)
        }
    }
}

/// Install a host closure into the dispatch table under `callback` —
/// standalone counterpart of [`native_symbol_register_with_dispatch`]
/// for embedders that separate symbol registration (may happen via the
/// WIT bindings from a guest adapter) from closure installation (native
/// side, holds the Rust state).
///
/// Later calls with the same `callback` REPLACE the entry.
pub fn dispatch_install<F>(callback: CallbackId, signature: NativeSignature, closure: F)
where
    F: Fn(&[WamrValue]) -> Result<Vec<WamrValue>, WamrError> + Send + Sync + 'static,
{
    dispatch::install(callback, signature, std::sync::Arc::new(closure));
}

/// Remove a dispatch entry. Returns true if one existed.
pub fn dispatch_remove(callback: CallbackId) -> bool {
    dispatch::remove(callback)
}

pub type CallbackId = u32;

/// Parse a WAMR-form native-symbol signature string (e.g. `"(*~i)i"`,
/// `"(*~$)"`, `"(iI)F"`) into a `NativeSignature`. Inverse of the
/// letter-form encoding this crate writes at register time; see the
/// `deferred_natives::parse_signature_string` doc for the accepted
/// grammar and error taxonomy. Round-trippable with any signature this
/// crate emits.
pub use deferred_natives::parse_signature_string;

#[derive(Debug, Clone)]
pub struct NativeSignature {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
}

/// Native-symbol parameter / result type slot. The four primitives map
/// 1:1 to WAMR sig letters `i` / `I` / `f` / `F`; the extended variants
/// map to the multi-char sig codes `*~` and `$` (dispatch-callback
/// **parameters only** — see the doc note on `signature_string`).
///
/// Stays `Copy` because every variant is a unit tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    /// Paired `*~` — pointer to a linear-memory buffer plus a following
    /// length. From the wasm caller's stack this is TWO i32 slots (ptr,
    /// len); the trampoline decodes both into a single
    /// `WamrValue::Bytes`. Only meaningful as a `params` entry; using
    /// this in `results` errors at `signature_string` time because
    /// returning host-side allocated buffers into guest memory is out
    /// of scope for this dispatch surface (guests supply an output
    /// buffer + return the written length instead).
    Bytes,
    /// `$` — null-terminated string in linear memory. One i32 slot at
    /// the wasm caller boundary (the offset); the trampoline walks
    /// until NUL and decodes into `WamrValue::String`. Same
    /// params-only restriction as `Bytes`.
    String,
}

/// Deferred native-symbol registration store — process-global. See the
/// header comment on the `native-symbols.wit` section above for the
/// full rationale.
///
/// The state-machine surface (register / drain / error-after-drain) is
/// compiled in every mode so unit tests can exercise it without needing
/// WAMR. The FFI call (`wasm_runtime_register_natives`) is
/// `#[cfg(feature = "wamr")]`; in skeleton mode the drain still flips the
/// "drained" flag so late-register attempts fail identically.
pub(crate) mod deferred_natives {
    use crate::{CallbackId, NativeSignature, ValType, WamrError};
    use std::ffi::CString;
    use std::sync::{LazyLock, Mutex};

    /// Snapshot of one native-symbol registration. Boxed at drain time so
    /// WAMR's retained pointers stay valid for the lifetime of the process.
    pub(crate) struct PendingReg {
        // module_name lives at least as long as the leaked Box holding
        // this PendingReg (i.e., forever); WAMR will keep the raw ptr.
        // Read-through-pointer in feature=wamr mode via .as_ptr() at
        // drain time. In skeleton mode the field is retained (correct
        // lifetime) but never dereferenced — hence the conditional
        // dead_code allow.
        #[cfg_attr(not(feature = "wamr"), allow(dead_code))]
        pub(crate) module_name: CString,
        // Per-symbol names / signatures kept aligned with `syms[i]`.
        // Prefixed with `_` — reads happen through the pointers stored
        // in `syms`, not by name here.
        pub(crate) _names: Vec<CString>,
        pub(crate) _sigs: Vec<CString>,
        #[cfg(feature = "wamr")]
        pub(crate) syms: Vec<wamr_sys::NativeSymbol>,
    }

    // SAFETY: PendingReg holds pointers into its own CString heap
    // allocations. After construction it is `Box::leak`ed into a
    // static-lifetime slot; nothing ever moves the PendingReg after
    // that, so the pointers stay valid. The Send impl is needed because
    // the mutex-guarded pending vec crosses thread boundaries when the
    // linker adds it from a wasmtime worker.
    unsafe impl Send for PendingReg {}

    struct State {
        drained: bool,
        pending: Vec<PendingReg>,
    }

    static DEFERRED: LazyLock<Mutex<State>> = LazyLock::new(|| {
        Mutex::new(State {
            drained: false,
            pending: Vec::new(),
        })
    });

    /// Convert a portable `NativeSignature` into WAMR's letter-form
    /// signature string. From `wasm_export.h` (WAMR native signature
    /// grammar):
    ///
    /// | code | meaning                                      |
    /// |------|----------------------------------------------|
    /// | `i`  | i32                                          |
    /// | `I`  | i64                                          |
    /// | `f`  | f32                                          |
    /// | `F`  | f64                                          |
    /// | `*~` | pointer to linear-memory buffer + length     |
    /// | `$`  | null-terminated string                       |
    /// | `r`  | externref (not surfaced by this crate)       |
    ///
    /// Params inside `(...)`; return type (if any) after the `)`.
    /// WAMR's signature grammar only encodes a single return kind;
    /// callers with multi-return native functions get truncated to the
    /// first (register-time TODO to warn).
    ///
    /// **Return type restriction** — `Bytes` and `String` are host-callback
    /// PARAMETERS only. Returning `*~` or `$` would require the host
    /// closure to allocate linear-memory space in the guest, which this
    /// dispatch surface does not do (WIT convention is caller-supplied
    /// output buffers). Attempting to include either in `sig.results`
    /// returns `Err`.
    pub(crate) fn signature_string(sig: &NativeSignature) -> Result<CString, WamrError> {
        fn letter(v: &ValType) -> &'static str {
            match v {
                ValType::I32 => "i",
                ValType::I64 => "I",
                ValType::F32 => "f",
                ValType::F64 => "F",
                ValType::Bytes => "*~",
                ValType::String => "$",
            }
        }
        // Reject Bytes / String in the result position — see doc comment.
        for (i, r) in sig.results.iter().enumerate() {
            if matches!(r, ValType::Bytes | ValType::String) {
                return Err(WamrError {
                    message: format!(
                        "signature_string: result[{i}] is {r:?} — Bytes/String are \
                         parameter-only in this dispatch surface (a wasm-side output \
                         buffer + I32 length return is the WIT convention)"
                    ),
                    code: None,
                });
            }
        }
        let mut s = String::from("(");
        for p in &sig.params {
            s.push_str(letter(p));
        }
        s.push(')');
        if let Some(first) = sig.results.first() {
            s.push_str(letter(first));
        }
        // Signature is ASCII by construction — no interior NULs possible.
        Ok(CString::new(s).expect("signature string is ASCII with no NULs"))
    }

    /// Inverse of `signature_string` — parse a WAMR-form signature
    /// (`"(*~$i)i"` and friends) back into a `NativeSignature`. Kept
    /// alongside the writer so round-trip tests can catch drift; also
    /// exposed for embedders that receive raw signature strings from
    /// external configuration and want to route them through the same
    /// register/install pathway.
    ///
    /// Grammar accepted (mirrors WAMR C code, restricted to what this
    /// crate marshals):
    ///
    ///   sig       := '(' *param_code ')' ?result_code
    ///   param_code := 'i' | 'I' | 'f' | 'F' | '*~' | '$'
    ///   result_code := 'i' | 'I' | 'f' | 'F'
    ///
    /// Explicit errors — no panics on malformed input:
    ///
    /// - `'*'` NOT followed by `'~'` → "`*` must be followed by `~`"
    /// - `'~'` in any position other than immediately after `'*'` →
    ///   "`~` only valid after `*`"
    /// - `'*~'` or `'$'` in the result slot →
    ///   "Bytes/String not allowed in result position"
    /// - `'r'` (externref) → "externref sig code 'r' not supported"
    /// - any other char / missing `(` / missing `)` → structural error
    // Single-purpose state-machine parser; splitting into helpers would
    // make the grammar harder to follow than the linear match already
    // is. Silence the pedantic length lint at the definition site.
    #[allow(clippy::too_many_lines)]
    pub fn parse_signature_string(s: &str) -> Result<NativeSignature, WamrError> {
        let bytes = s.as_bytes();
        let mut i = 0usize;
        if bytes.first() != Some(&b'(') {
            return Err(WamrError {
                message: format!("parse_signature_string: expected leading '(', got {s:?}"),
                code: None,
            });
        }
        i += 1;
        let mut params: Vec<ValType> = Vec::new();
        loop {
            let Some(&c) = bytes.get(i) else {
                return Err(WamrError {
                    message: format!(
                        "parse_signature_string: unterminated params list — missing ')' in {s:?}"
                    ),
                    code: None,
                });
            };
            if c == b')' {
                i += 1;
                break;
            }
            match c {
                b'i' => {
                    params.push(ValType::I32);
                    i += 1;
                }
                b'I' => {
                    params.push(ValType::I64);
                    i += 1;
                }
                b'f' => {
                    params.push(ValType::F32);
                    i += 1;
                }
                b'F' => {
                    params.push(ValType::F64);
                    i += 1;
                }
                b'*' => {
                    // `*` must be followed by `~` — pair them into one
                    // Bytes slot.
                    match bytes.get(i + 1) {
                        Some(&b'~') => {
                            params.push(ValType::Bytes);
                            i += 2;
                        }
                        _ => {
                            return Err(WamrError {
                                message: format!(
                                    "parse_signature_string: `*` must be followed by `~` \
                                     at byte {i} in {s:?}"
                                ),
                                code: None,
                            });
                        }
                    }
                }
                b'~' => {
                    // A bare `~` (not consumed above by the `*` arm)
                    // is a grammar violation.
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: `~` only valid after `*` \
                             at byte {i} in {s:?}"
                        ),
                        code: None,
                    });
                }
                b'$' => {
                    params.push(ValType::String);
                    i += 1;
                }
                b'r' => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: externref sig code `r` not \
                             supported (dispatch surface does not marshal host refs) \
                             at byte {i} in {s:?}"
                        ),
                        code: None,
                    });
                }
                other => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: unrecognized param code {:?} at byte {i} \
                             in {s:?}",
                            other as char
                        ),
                        code: None,
                    });
                }
            }
        }
        // Result slot: at most one primitive code. `*~` / `$` are
        // parameter-only per the writer's contract.
        let results: Vec<ValType> = if i == bytes.len() {
            Vec::new()
        } else {
            let c = bytes[i];
            let t = match c {
                b'i' => ValType::I32,
                b'I' => ValType::I64,
                b'f' => ValType::F32,
                b'F' => ValType::F64,
                b'*' | b'$' => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: Bytes/String not allowed in \
                             result position (byte {i} in {s:?})"
                        ),
                        code: None,
                    });
                }
                b'~' => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: `~` only valid after `*` \
                             at byte {i} in {s:?}"
                        ),
                        code: None,
                    });
                }
                other => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: unrecognized result code {:?} \
                             at byte {i} in {s:?}",
                            other as char
                        ),
                        code: None,
                    });
                }
            };
            if i + 1 != bytes.len() {
                return Err(WamrError {
                    message: format!(
                        "parse_signature_string: trailing input after result code \
                         at byte {} in {s:?}",
                        i + 1
                    ),
                    code: None,
                });
            }
            vec![t]
        };
        Ok(NativeSignature { params, results })
    }

    /// Real dispatch trampoline — one trampoline for every registered
    /// symbol, differentiated per-call by the `attachment` slot on
    /// WAMR's `NativeSymbol` (populated at register time with the
    /// caller's `CallbackId`, recovered here via
    /// `wasm_runtime_get_function_attachment`).
    ///
    /// Uses WAMR's RAW native ABI (`wasm_runtime_register_natives_raw`)
    /// rather than the typed ABI. The raw ABI passes every arg through
    /// a `uint64*` slot array with the signature interpreted at the
    /// callee — exactly the shape we need for dynamic dispatch keyed by
    /// a runtime signature; the typed ABI would require a distinct
    /// trampoline per signature (or libffi / inline asm) which is a
    /// heavier lift for zero gain here.
    ///
    /// Per `native_raw_get_arg` in WAMR's `wasm_export.h`, each param —
    /// regardless of width — occupies one u64 slot with the value cast
    /// from the low bits. Returns write back to `args[0]` cast to the
    /// return type. This trampoline honors that contract.
    ///
    /// Errors surface as WAMR exceptions (via
    /// `wasm_runtime_set_exception`), so guest-side call sites see a
    /// clean trap with a message instead of an aborted process. Cases:
    /// - no dispatch entry for the CallbackId
    /// - closure returned Err
    /// - result-type / result-value mismatch
    #[cfg(feature = "wamr")]
    pub(crate) unsafe extern "C" fn dispatch_trampoline_raw(
        exec_env: wamr_sys::wasm_exec_env_t,
        args: *mut u64,
    ) {
        use crate::{dispatch, ValType, WamrValue};
        use std::ffi::CString;

        // Retrieve CallbackId from the NativeSymbol's `attachment` slot,
        // populated by `register` above with `callback as usize as *mut _`.
        // Round-trip cast reads the same bits back out as u32.
        let att = wamr_sys::wasm_runtime_get_function_attachment(exec_env);
        let cid = att as usize as CallbackId;

        // Fallible helper: on any error, set a WAMR exception and let
        // the interpreter trap. Never panic — panicking across an FFI
        // boundary into WAMR-generated code is undefined behavior.
        let set_exc = |msg: String| {
            let inst = unsafe { wamr_sys::wasm_runtime_get_module_inst(exec_env) };
            // NULs shouldn't appear in host-composed messages; if they
            // do, fall back to a static string rather than panic.
            let cmsg = CString::new(msg).unwrap_or_else(|_| {
                CString::new("host-wamr: exception message contained NUL")
                    .expect("static string has no NUL")
            });
            unsafe { wamr_sys::wasm_runtime_set_exception(inst, cmsg.as_ptr()) };
        };

        let entry = match dispatch::get(cid) {
            Some(e) => e,
            None => {
                set_exc(format!(
                    "host-wamr: no dispatch entry for CallbackId {cid} \
                     (dispatch_install must precede invocation)"
                ));
                return;
            }
        };

        let sig = &entry.signature;
        let mut wargs = Vec::with_capacity(sig.params.len());
        // Slot index is TRACKED separately from param index: primitives
        // and `$` consume one u64 slot each; `*~` consumes two (pointer
        // then length). WAMR's RAW ABI packs each wasm-side stack cell
        // into its own u64 slot regardless of type width, so a
        // `(*~$)` signature reads 2 + 1 = 3 slots.
        let mut slot_idx: usize = 0;
        // Cache the module inst once for buffer/string decoding — the
        // WAMR helper does a hashmap lookup on each call, no point
        // paying it per arg.
        let module_inst = unsafe { wamr_sys::wasm_runtime_get_module_inst(exec_env) };
        for (arg_idx, ty) in sig.params.iter().enumerate() {
            match ty {
                ValType::I32 => {
                    let slot = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    wargs.push(WamrValue::I32(slot as u32 as i32));
                }
                ValType::I64 => {
                    let slot = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    wargs.push(WamrValue::I64(slot as i64));
                }
                ValType::F32 => {
                    let slot = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    wargs.push(WamrValue::F32(f32::from_bits(slot as u32)));
                }
                ValType::F64 => {
                    let slot = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    wargs.push(WamrValue::F64(f64::from_bits(slot)));
                }
                ValType::Bytes => {
                    // Two-slot decode: [offset, length]. Both wasm-side
                    // i32s land in the low 32 bits of a u64 slot;
                    // strip to u32 first so a stray sign-extended high
                    // half from a caller can't be misread as length.
                    let raw_off = unsafe { *args.add(slot_idx) };
                    let raw_len = unsafe { *args.add(slot_idx + 1) };
                    slot_idx += 2;
                    let offset = u64::from(raw_off as u32);
                    let len = u64::from(raw_len as u32);
                    // Bounds-check via WAMR before we can safely
                    // materialize a native pointer. The validate helper
                    // ALSO sets a WAMR exception on failure per its
                    // header contract, but we set our own message so
                    // the trap carries the argument index and offsets
                    // the caller actually saw — much easier to
                    // diagnose than WAMR's generic "out of bounds".
                    let ok = unsafe {
                        wamr_sys::wasm_runtime_validate_app_addr(module_inst, offset, len)
                    };
                    if !ok {
                        set_exc(format!(
                            "host-wamr: dispatch arg {arg_idx} out of bounds \
                             (offset={offset}, len={len})"
                        ));
                        return;
                    }
                    let native = unsafe {
                        wamr_sys::wasm_runtime_addr_app_to_native(module_inst, offset)
                    };
                    if native.is_null() {
                        set_exc(format!(
                            "host-wamr: dispatch arg {arg_idx} addr_app_to_native \
                             returned NULL (offset={offset}, len={len})"
                        ));
                        return;
                    }
                    // SAFETY: validate_app_addr returned true, so
                    // `native..native+len` sits inside guest linear
                    // memory; the slice is contiguous by wasm memory
                    // model. Copy immediately — we drop back into the
                    // closure with an OWNED Vec, so a subsequent memory
                    // grow (which invalidates the native pointer) is
                    // harmless. Zero-length is well-defined for
                    // from_raw_parts as long as the pointer is
                    // dereferenceable at the base (validate guaranteed
                    // that when len == 0).
                    let bytes: Vec<u8> = unsafe {
                        std::slice::from_raw_parts(native as *const u8, len as usize).to_vec()
                    };
                    wargs.push(WamrValue::Bytes(bytes));
                }
                ValType::String => {
                    // One-slot decode: [offset]. Length is discovered
                    // via NUL walk (WAMR's validate_app_str_addr walks
                    // it under the hood as part of the validation).
                    let raw_off = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    let offset = u64::from(raw_off as u32);
                    let ok = unsafe {
                        wamr_sys::wasm_runtime_validate_app_str_addr(module_inst, offset)
                    };
                    if !ok {
                        set_exc(format!(
                            "host-wamr: dispatch arg {arg_idx} not a valid app-space \
                             string (offset={offset})"
                        ));
                        return;
                    }
                    let native = unsafe {
                        wamr_sys::wasm_runtime_addr_app_to_native(module_inst, offset)
                    };
                    if native.is_null() {
                        set_exc(format!(
                            "host-wamr: dispatch arg {arg_idx} addr_app_to_native \
                             returned NULL (offset={offset})"
                        ));
                        return;
                    }
                    // SAFETY: validate_app_str_addr confirmed a NUL
                    // terminator lives inside guest memory; CStr::from_ptr
                    // walks until that NUL. `to_string_lossy` converts
                    // invalid UTF-8 to U+FFFD rather than trapping —
                    // strict-UTF8 opt-in is a follow-up if a caller
                    // needs it (would surface as a separate ValType
                    // variant / trap).
                    let s = unsafe {
                        std::ffi::CStr::from_ptr(native as *const std::os::raw::c_char)
                            .to_string_lossy()
                            .into_owned()
                    };
                    wargs.push(WamrValue::String(s));
                }
            }
        }

        // Catch panics from user closures — Rust unwinding across an
        // extern "C" boundary into WAMR is UB. Convert to a WAMR
        // exception with a clear message.
        let call = std::panic::AssertUnwindSafe(|| (entry.callback)(&wargs));
        let result = match std::panic::catch_unwind(call) {
            Ok(r) => r,
            Err(_) => {
                set_exc(format!(
                    "host-wamr callback (CallbackId {cid}) panicked"
                ));
                return;
            }
        };

        match result {
            Ok(rets) => {
                // Wasm 1.0 core is single-return. If the signature
                // declares no results, we're done. If it declares one,
                // pack the first returned value into args[0].
                if let (Some(rty), Some(r)) = (sig.results.first(), rets.first()) {
                    let bits: u64 = match (rty, r) {
                        (ValType::I32, WamrValue::I32(x)) => *x as u32 as u64,
                        (ValType::I64, WamrValue::I64(x)) => *x as u64,
                        (ValType::F32, WamrValue::F32(x)) => u64::from(x.to_bits()),
                        (ValType::F64, WamrValue::F64(x)) => x.to_bits(),
                        _ => {
                            set_exc(format!(
                                "host-wamr callback (CallbackId {cid}): \
                                 result type/value mismatch (sig {rty:?}, \
                                 value {r:?})"
                            ));
                            return;
                        }
                    };
                    // SAFETY: WAMR's raw ABI reserves args[0] for the
                    // return value even when the sig has no params.
                    unsafe { *args = bits };
                }
            }
            Err(e) => {
                set_exc(format!("host-wamr callback: {}", e.message));
            }
        }
    }

    pub(crate) fn register(
        module_name: &str,
        function_name: &str,
        signature: NativeSignature,
        callback: CallbackId,
    ) -> Result<(), WamrError> {
        // Guard against interior NULs BEFORE touching global state.
        let module_cs = CString::new(module_name).map_err(|_| WamrError {
            message: format!(
                "native_symbol_register: module name {module_name:?} contains interior NUL"
            ),
            code: None,
        })?;
        let name_cs = CString::new(function_name).map_err(|_| WamrError {
            message: format!(
                "native_symbol_register: function name {function_name:?} contains interior NUL"
            ),
            code: None,
        })?;
        // signature_string can now fail — it rejects Bytes/String in the
        // result slot (parameter-only per the dispatch-surface contract).
        // Propagate the diagnostic to the caller unchanged.
        let sig_cs = signature_string(&signature)?;

        let mut guard = DEFERRED.lock().expect("deferred natives mutex poisoned");
        if guard.drained {
            return Err(WamrError {
                message: format!(
                    "native_symbol_register({module_name:?}/{function_name:?}): \
                     registration must precede module load; WAMR requires all \
                     native symbols to be present at instantiation time"
                ),
                code: None,
            });
        }

        #[cfg(feature = "wamr")]
        let syms = {
            let sym = wamr_sys::NativeSymbol {
                symbol: name_cs.as_ptr(),
                func_ptr: dispatch_trampoline_raw as *mut _,
                signature: sig_cs.as_ptr(),
                // WAMR preserves this pointer and exposes it via
                // `wasm_runtime_get_function_attachment(exec_env)` inside
                // the native call — the trampoline reads it back to pick
                // a CallbackId → host closure from the dispatch table.
                attachment: callback as usize as *mut _,
            };
            vec![sym]
        };

        guard.pending.push(PendingReg {
            module_name: module_cs,
            _names: vec![name_cs],
            _sigs: vec![sig_cs],
            #[cfg(feature = "wamr")]
            syms,
        });
        // Silence "unused" on skeleton builds where `callback` isn't
        // consumed into a NativeSymbol.
        let _ = callback;
        Ok(())
    }

    /// Drain pending registrations into WAMR. Idempotent — a second call
    /// is a no-op. Called from `module_from_bytes` and `instance_new`.
    pub(crate) fn drain_into_wamr() {
        let mut guard = DEFERRED.lock().expect("deferred natives mutex poisoned");
        if guard.drained {
            return;
        }
        let pending = std::mem::take(&mut guard.pending);
        guard.drained = true;
        // Drop the mutex BEFORE calling into WAMR — the FFI may (in
        // principle) reenter host code that touches DEFERRED.
        drop(guard);

        for reg in pending {
            // Box::leak: WAMR retains raw pointers into `reg.syms` and
            // the CString buffers. Nothing may move or free them. The
            // process-global runtime never gets torn down, so leaking
            // is the right lifetime.
            let leaked: &'static mut PendingReg = Box::leak(Box::new(reg));
            #[cfg(feature = "wamr")]
            {
                // Use the RAW register variant — see the
                // `dispatch_trampoline_raw` doc comment for why. Both
                // typed and raw registrations satisfy WAMR's import
                // linker check identically; the difference is only in
                // the calling convention at invocation time.
                let ok = unsafe {
                    wamr_sys::wasm_runtime_register_natives_raw(
                        leaked.module_name.as_ptr(),
                        leaked.syms.as_mut_ptr(),
                        leaked.syms.len() as u32,
                    )
                };
                if !ok {
                    // Log to stderr — we can't propagate an error out of
                    // module load, and the guest's subsequent
                    // import-link failure will surface a proper
                    // module-load error to the caller.
                    eprintln!(
                        "host-wamr: wasm_runtime_register_natives_raw failed for module {:?}",
                        leaked.module_name
                    );
                }
            }
            #[cfg(not(feature = "wamr"))]
            {
                // No FFI to call. Retaining `leaked` is fine — the
                // pointers into its CStrings are still valid, they
                // just aren't handed to anything.
                let _ = leaked;
            }
        }
    }

    /// Test-only introspection helpers — not part of the public API.
    #[cfg(test)]
    pub(crate) fn reset_for_tests() {
        let mut guard = DEFERRED.lock().expect("deferred natives mutex poisoned");
        // NOTE: does not reclaim leaked pointers from previous drains —
        // it only clears the pending vec and lowers the drained flag so
        // a subsequent register/drain cycle can be exercised.
        guard.pending.clear();
        guard.drained = false;
    }

    #[cfg(test)]
    pub(crate) fn pending_len() -> usize {
        DEFERRED
            .lock()
            .expect("deferred natives mutex poisoned")
            .pending
            .len()
    }

    #[cfg(test)]
    pub(crate) fn is_drained() -> bool {
        DEFERRED
            .lock()
            .expect("deferred natives mutex poisoned")
            .drained
    }
}

// -----------------------------------------------------------------------------
// Dispatch table — CallbackId → (signature, host closure).
//
// The trampoline (`deferred_natives::dispatch_trampoline_raw`) reads the
// CallbackId from WAMR's `attachment` slot and looks up the entry here.
// Signature is stored alongside the closure so the trampoline can decode
// the raw u64 slot array without a second registry.
//
// Process-global to match `deferred_natives::DEFERRED` — the underlying
// WAMR runtime is itself a process singleton, and native symbols are
// registered against that singleton. A per-runtime dispatch table would
// only muddy that.
//
// Concurrency model: `RwLock` because the read side (trampoline) runs
// on every guest call to a registered native, while the write side
// (registration) is rare and single-shot. Reads clone the `Arc<dyn Fn>`
// + signature out and drop the guard BEFORE invoking the closure — the
// closure must be free to reenter `dispatch_install` (unusual but
// well-defined) without deadlocking.
// -----------------------------------------------------------------------------

pub(crate) mod dispatch {
    use crate::{CallbackId, NativeSignature, WamrError, WamrValue};
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, RwLock};

    /// Public shape of a host closure the dispatch table can hold.
    /// `Send + Sync` because WAMR may invoke on any OS thread (tokio
    /// worker migration); `'static` because entries outlive individual
    /// calls.
    pub type HostCallback = Arc<
        dyn Fn(&[WamrValue]) -> Result<Vec<WamrValue>, WamrError> + Send + Sync + 'static,
    >;

    /// One dispatch entry. `Clone` because `get()` clones the entry out
    /// under the read lock and hands the clone to the trampoline; only
    /// the `Arc` refcount bumps — the closure itself is not deep-copied.
    ///
    /// Fields are read exclusively from the wamr-gated trampoline;
    /// skeleton builds retain them (for identical shape) but never
    /// touch them, hence the conditional `dead_code` allow.
    #[derive(Clone)]
    #[cfg_attr(not(feature = "wamr"), allow(dead_code))]
    pub(crate) struct Entry {
        pub(crate) signature: NativeSignature,
        pub(crate) callback: HostCallback,
    }

    static TABLE: LazyLock<RwLock<HashMap<CallbackId, Entry>>> =
        LazyLock::new(|| RwLock::new(HashMap::new()));

    /// Install (or replace) the entry for `id`.
    pub(crate) fn install(id: CallbackId, sig: NativeSignature, cb: HostCallback) {
        let mut g = TABLE.write().expect("dispatch table poisoned");
        g.insert(id, Entry { signature: sig, callback: cb });
    }

    /// Remove the entry for `id`. Returns whether an entry existed.
    pub(crate) fn remove(id: CallbackId) -> bool {
        let mut g = TABLE.write().expect("dispatch table poisoned");
        g.remove(&id).is_some()
    }

    /// Clone out the entry for `id`, if any. Drops the lock before
    /// returning — the trampoline invokes the callback WITHOUT holding
    /// the dispatch lock, so reentrant register/lookup is safe.
    ///
    /// Only called from the wamr-gated trampoline; skeleton builds
    /// retain the fn for identical shape but never call it.
    #[cfg_attr(not(feature = "wamr"), allow(dead_code))]
    pub(crate) fn get(id: CallbackId) -> Option<Entry> {
        TABLE.read().expect("dispatch table poisoned").get(&id).cloned()
    }

    #[cfg(test)]
    pub(crate) fn clear_for_tests() {
        TABLE.write().expect("dispatch table poisoned").clear();
    }

    #[cfg(test)]
    pub(crate) fn contains(id: CallbackId) -> bool {
        TABLE.read().expect("dispatch table poisoned").contains_key(&id)
    }

    #[cfg(test)]
    pub(crate) fn len() -> usize {
        TABLE.read().expect("dispatch table poisoned").len()
    }
}

// -----------------------------------------------------------------------------
// wasi.wit — attach WASI Preview 1 context
// -----------------------------------------------------------------------------

/// DEPRECATED — WAMR sets WASI ctx on the MODULE before
/// instantiation, not on the instance. Kept as a stub for
/// consumers still on the old signature; new callers should use
/// [`module_set_wasi_ctx`] before [`instance_new`].
pub fn wasi_attach(_instance: &WamrInstance, _ctx: WasiCtx) -> Result<(), WamrError> {
    Err(WamrError {
        message: "wasi_attach: use module_set_wasi_ctx pre-instantiation instead".into(),
        code: None,
    })
}

/// Attach a WASI ctx to a module. MUST be called before
/// [`instance_new`] is invoked on the same module — WAMR's
/// libc-uvwasi backend reads the ctx at instantiation time and
/// snapshots argv/env/preopens.
pub fn module_set_wasi_ctx(module: &mut WamrModule, ctx: WasiCtx) -> Result<(), WamrError> {
    #[cfg(feature = "wamr")]
    {
        ensure_thread_env();
        let mut b = wamr_rust_sdk::wasi_context::WasiCtxBuilder::new();
        if !ctx.args.is_empty() {
            let refs: Vec<&str> = ctx.args.iter().map(|s| s.as_str()).collect();
            b = b.set_arguments(refs);
        }
        if !ctx.env_vars.is_empty() {
            let joined: Vec<String> =
                ctx.env_vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
            let refs: Vec<&str> = joined.iter().map(|s| s.as_str()).collect();
            b = b.set_env_vars(refs);
        }
        if !ctx.preopens.is_empty() {
            let hosts: Vec<&str> = ctx.preopens.iter().map(|(h, _)| h.as_str()).collect();
            let guests: Vec<&str> = ctx.preopens.iter().map(|(_, g)| g.as_str()).collect();
            b = b.set_pre_open_path(hosts, guests);
        }
        let wc = b.build();
        module.inner.set_wasi_context(wc);
        Ok(())
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (module, ctx);
        todo!("WAMR skeleton: enable --features wamr for the real body")
    }
}

#[derive(Debug, Clone, Default)]
pub struct WasiCtx {
    pub args: Vec<String>,
    pub env_vars: Vec<(String, String)>,
    pub preopens: Vec<(String, String)>, // (host, guest)
}

// -----------------------------------------------------------------------------
// aot.wit — pre-compiled format detection
// -----------------------------------------------------------------------------

/// Sniff for WAMR's AoT magic header. WAMR AoT files start with
/// `\0AoT` per the header format documented in wamr-compiler.
pub fn is_aot(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\0AoT")
}

// -----------------------------------------------------------------------------
// Error type
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct WamrError {
    pub message: String,
    pub code: Option<u32>,
}

impl std::fmt::Display for WamrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(c) => write!(f, "WAMR error [{c}]: {}", self.message),
            None => write!(f, "WAMR error: {}", self.message),
        }
    }
}

impl std::error::Error for WamrError {}

#[cfg(feature = "wamr")]
fn map_err(e: wamr_rust_sdk::RuntimeError) -> WamrError {
    WamrError {
        message: format!("{e}"),
        code: None,
    }
}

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

use wasmtime::component::{HasData, Resource};

/// HasData marker so the bindgen'd `add_to_linker` calls can route
/// `T` (the linker's state type) back to a `&mut HostState`.
pub struct HostData;

impl HasData for HostData {
    type Data<'a> = &'a mut HostState;
}

// ---- types ----

impl host::wamr::types::Host for HostState {}

// ---- runtime ----

impl host::wamr::runtime::Host for HostState {}

impl host::wamr::runtime::HostRuntime for HostState {
    fn new(&mut self, config: host::wamr::runtime::RuntimeConfig) -> Resource<WamrRuntime> {
        let mode = match config.exec_mode {
            host::wamr::runtime::ExecMode::Interpreter => ExecMode::Interpreter,
            host::wamr::runtime::ExecMode::FastInterp => ExecMode::FastInterp,
            host::wamr::runtime::ExecMode::Aot => ExecMode::Aot,
            host::wamr::runtime::ExecMode::Jit => ExecMode::Jit,
        };
        let rt = runtime_new(mode, config.heap_size, config.stack_size);
        self.table.push(rt).expect("runtime table push")
    }

    fn drop(&mut self, rep: Resource<WamrRuntime>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

// ---- module ----

impl host::wamr::module::Host for HostState {}

impl host::wamr::module::HostModule for HostState {
    fn from_bytes(
        &mut self,
        runtime: Resource<WamrRuntime>,
        bytes: Vec<u8>,
        name: Option<String>,
    ) -> Result<Resource<WamrModule>, host::wamr::types::Error> {
        let rt = self.table.get(&runtime).map_err(err)?;
        let module = module_from_bytes(rt, &bytes, name.as_deref()).map_err(portable_err)?;
        Ok(self.table.push(module).expect("module table push"))
    }

    fn export_names(&mut self, self_: Resource<WamrModule>) -> Vec<String> {
        // Real FFI walk lives in the `module_export_names` free
        // function; this wrapper just resolves the resource handle.
        match self.table.get(&self_) {
            Ok(m) => module_export_names(m),
            Err(_) => Vec::new(),
        }
    }

    fn import_names(&mut self, self_: Resource<WamrModule>) -> Vec<String> {
        match self.table.get(&self_) {
            Ok(m) => module_import_names(m),
            Err(_) => Vec::new(),
        }
    }

    fn set_wasi_ctx(
        &mut self,
        self_: Resource<WamrModule>,
        ctx: host::wamr::module::WasiCtx,
    ) -> Result<(), host::wamr::types::Error> {
        let portable = WasiCtx {
            args: ctx.args,
            env_vars: ctx.env_vars,
            preopens: ctx.preopens,
        };
        let m = self.table.get_mut(&self_).map_err(err)?;
        module_set_wasi_ctx(m, portable).map_err(portable_err)
    }

    fn drop(&mut self, rep: Resource<WamrModule>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

// ---- instance + function ----

impl host::wamr::instance::Host for HostState {}

impl host::wamr::instance::HostInstance for HostState {
    fn new(
        &mut self,
        runtime: Resource<WamrRuntime>,
        module: Resource<WamrModule>,
        stack_size: Option<u32>,
    ) -> Resource<WamrInstance> {
        let rt = self.table.get(&runtime).expect("runtime lookup");
        let m = self.table.get(&module).expect("module lookup");
        let inst = instance_new(rt, m, stack_size)
            .unwrap_or_else(|e| panic!("wamr instance_new: {e}"));
        let resource = self.table.push(inst).expect("instance table push");
        self.last_instance_rep = Some(resource.rep());
        resource
    }

    fn find_export(
        &mut self,
        self_: Resource<WamrInstance>,
        name: String,
    ) -> Option<Resource<WamrFunction>> {
        let inst = self.table.get(&self_).ok()?;
        let f = instance_find_export(inst, &name)?;
        self.table.push(f).ok()
    }

    fn drop(&mut self, rep: Resource<WamrInstance>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

impl host::wamr::instance::HostFunction for HostState {
    fn call(
        &mut self,
        self_: Resource<WamrFunction>,
        args: Vec<host::wamr::types::Value>,
    ) -> Result<Vec<host::wamr::types::Value>, host::wamr::types::Error> {
        // For the call, we need BOTH the function and the instance.
        // The WIT contract passes only the function handle — the
        // adapter's guest-side wrapper stitches them together via
        // its own state. Since our HostState doesn't currently track
        // "which instance did this function come from", we take the
        // most-recently-pushed instance as a heuristic. That's fine
        // for single-instance-at-a-time adapters (adapter-wamr).
        //
        // A future refinement threads the instance handle through the
        // WIT signature or stashes the instance-id on the function
        // resource itself.
        let mapped_args: Vec<WamrValue> = args
            .into_iter()
            .map(|v| match v {
                host::wamr::types::Value::VI32(x) => WamrValue::I32(x),
                host::wamr::types::Value::VI64(x) => WamrValue::I64(x),
                host::wamr::types::Value::VF32(x) => WamrValue::F32(x),
                host::wamr::types::Value::VF64(x) => WamrValue::F64(x),
            })
            .collect();
        // The SDK's `Function::call` takes both a &Function and
        // an &Instance. Our WIT threads only the function. Look up
        // both by rep BEFORE calling — copy the raw SDK values out
        // so we don't hold table borrows across the call.
        //
        // wamr_rust_sdk::Function wraps a `wasm_function_inst_t`
        // (raw pointer). Instance wraps a `wasm_module_inst_t`
        // (raw pointer). Both are Copy; cloning is free.
        let inst_rep = self.last_instance_rep.expect("no instance registered");
        #[cfg(feature = "wamr")]
        let rets = {
            let inst_ref: &WamrInstance = self
                .table
                .get(&Resource::<WamrInstance>::new_borrow(inst_rep))
                .expect("last instance lookup");
            let func_ref: &WamrFunction = self.table.get(&self_).map_err(err)?;
            let r = function_call(func_ref, inst_ref, &mapped_args).map_err(portable_err)?;
            r
        };
        #[cfg(not(feature = "wamr"))]
        let rets: Vec<WamrValue> = {
            let _ = (inst_rep, self_, &mapped_args);
            todo!("skeleton")
        };
        // Map back to the WIT-side `types.value` shape — primitives only
        // (the WIT surface predates the extended `Bytes`/`String`
        // WamrValue variants; those are dispatch-callback shapes, not
        // wasm return values). `function_call` above decodes wasm
        // returns from `wasm_func_get_result_types`, which only yields
        // the four wasm 1.0 valkinds — so Bytes/String here would
        // indicate an internal bug. Surface it as an error rather than
        // panic.
        let mut mapped: Vec<host::wamr::types::Value> = Vec::with_capacity(rets.len());
        for v in rets {
            let m = match v {
                WamrValue::I32(x) => host::wamr::types::Value::VI32(x),
                WamrValue::I64(x) => host::wamr::types::Value::VI64(x),
                WamrValue::F32(x) => host::wamr::types::Value::VF32(x),
                WamrValue::F64(x) => host::wamr::types::Value::VF64(x),
                other @ (WamrValue::Bytes(_) | WamrValue::String(_)) => {
                    return Err(host::wamr::types::Error {
                        message: format!(
                            "HostFunction::call: unexpected {other:?} in wasm return \
                             values (WIT surface carries primitives only)"
                        ),
                        code: None,
                    });
                }
            };
            mapped.push(m);
        }
        Ok(mapped)
    }

    fn drop(&mut self, rep: Resource<WamrFunction>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

// ---- native-symbols ----

impl host::wamr::native_symbols::Host for HostState {
    fn register(
        &mut self,
        runtime: Resource<WamrRuntime>,
        module_name: String,
        function_name: String,
        signature: host::wamr::native_symbols::Signature,
        callback: host::wamr::native_symbols::CallbackId,
    ) -> Result<(), host::wamr::types::Error> {
        // Route through the free function — it stages into the
        // deferred store; the drain happens at module_from_bytes /
        // instance_new. Registrations after the first drain return
        // Err with a specific "must precede module load" message.
        let rt = self.table.get(&runtime).map_err(err)?;
        let sig = NativeSignature {
            params: signature.params.into_iter().map(map_valtype).collect(),
            results: signature.results.into_iter().map(map_valtype).collect(),
        };
        native_symbol_register(rt, &module_name, &function_name, sig, callback)
            .map_err(portable_err)
    }
}

/// Map the bindgen'd `native_symbols::ValType` enum into our portable
/// `ValType`. Kept out of the impl body so the enum layout stays local
/// to the mapping code.
fn map_valtype(v: host::wamr::native_symbols::ValType) -> ValType {
    use host::wamr::native_symbols::ValType as B;
    match v {
        B::I32 => ValType::I32,
        B::I64 => ValType::I64,
        B::F32 => ValType::F32,
        B::F64 => ValType::F64,
    }
}

// ---- wasi ----

impl host::wamr::wasi::Host for HostState {}

// ---- aot ----

impl host::wamr::aot::Host for HostState {
    fn is_aot(&mut self, bytes: Vec<u8>) -> bool {
        is_aot(&bytes)
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/timers — Layer-1 uniform sleep primitive (ADR 0004).
//
// Sync bodies. Unlike the wasmtime-side impl in wasmos-runtime — which
// runs inside a tokio runtime and routes through
// `tokio::task::spawn_blocking(std::thread::sleep)` — this crate has no
// ambient tokio, and its wamr-touching bodies are already sync. Calling
// `std::thread::sleep` directly is the right shape here.
//
// Monotonic reference: `std::time::Instant`, captured lazily via a
// process-wide OnceLock so `monotonic-now-nanos` reports nanoseconds
// since host-wamr's first observation of the clock. Guests only need
// self-consistency (deadline math), not a specific epoch.
//
// Errors: WIT signature is `result<_, error>` from `wasmos:runtime/types`.
// `std::thread::sleep` cannot fail, so both wait-* return `Ok(())`
// unconditionally. The `error` slot exists so future host implementations
// can surface `unsupported` when the mechanism is missing.
// ---------------------------------------------------------------------------

/// Process-wide anchor for the monotonic clock. Set on first read; stays
/// fixed for the lifetime of the process so subsequent readings are
/// monotonic-relative to it.
static MONOTONIC_EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn timers_monotonic_now_nanos() -> u64 {
    let epoch = MONOTONIC_EPOCH.get_or_init(std::time::Instant::now);
    // Duration::as_nanos returns u128; realistic process lifetimes stay
    // well under u64::MAX ns (~584 years). Saturating cast keeps the
    // API infallible.
    let d = epoch.elapsed();
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

fn timers_wait_for_nanos(nanos: u64) {
    if nanos == 0 {
        return;
    }
    std::thread::sleep(std::time::Duration::from_nanos(nanos));
}

fn timers_wait_until_nanos(deadline_ns: u64) {
    let now = timers_monotonic_now_nanos();
    if deadline_ns <= now {
        return;
    }
    let remaining = deadline_ns - now;
    timers_wait_for_nanos(remaining);
}

impl wasmos::host::timers::Host for HostState {
    fn wait_for_nanos(
        &mut self,
        nanos: u64,
    ) -> std::result::Result<(), wasmos::runtime::types::Error> {
        timers_wait_for_nanos(nanos);
        Ok(())
    }
    fn wait_until_nanos(
        &mut self,
        deadline_monotonic_ns: u64,
    ) -> std::result::Result<(), wasmos::runtime::types::Error> {
        timers_wait_until_nanos(deadline_monotonic_ns);
        Ok(())
    }
    fn monotonic_now_nanos(&mut self) -> u64 {
        timers_monotonic_now_nanos()
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/http — Layer-1 uniform fetch primitive (ADR 0004).
//
// Sync body. `reqwest::blocking::Client` runs its own internal tokio
// runtime on a background thread, so it's safe to call from anywhere.
// Kept as a process-wide singleton so connection pooling works.
//
// Timeout: reqwest's blocking client takes a `std::time::Duration`. A
// `timeout-ns` of 0 means "no timeout override" per the WIT doc — we
// skip `builder.timeout(...)` in that case so the reqwest default
// applies.
//
// Error mapping:
// - URL / method / header parse failures -> invalid-argument
// - Connect / TLS / read / timeout       -> io
// ---------------------------------------------------------------------------

use wasmos::host::http::{Request as HttpRequest, Response as HttpResponse};
use wasmos::runtime::types::{Error as WasmosError, ErrorCategory as WasmosErrCat};

/// Blocking reqwest client, built once per process. Reused across all
/// `fetch` calls so connection pooling actually works. Timeout is applied
/// per-request via `RequestBuilder::timeout` — no global default here.
fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .build()
            .expect("reqwest::blocking::Client build")
    })
}

fn http_parse_method(s: &str) -> std::result::Result<reqwest::Method, WasmosError> {
    reqwest::Method::from_bytes(s.as_bytes()).map_err(|e| WasmosError {
        category: WasmosErrCat::InvalidArgument,
        message: format!("invalid HTTP method {s:?}: {e}"),
    })
}

fn http_classify_reqwest_err(e: reqwest::Error) -> WasmosError {
    // reqwest doesn't expose a granular error-kind enum publicly enough
    // to cleanly distinguish "builder / URL parse" vs "network I/O",
    // so lean on the Builder marker for URL/builder failures and treat
    // everything else as `io`. Timeout is a subclass of io — same
    // classification; the message carries the distinction.
    let category = if e.is_builder() {
        WasmosErrCat::InvalidArgument
    } else {
        WasmosErrCat::Io
    };
    WasmosError {
        category,
        message: format!("reqwest: {e}"),
    }
}

fn http_fetch(req: HttpRequest) -> std::result::Result<HttpResponse, WasmosError> {
    let client = http_client();
    let method = http_parse_method(&req.method)?;
    let mut builder = client.request(method, &req.url);

    for (name, value) in req.headers.into_iter() {
        let hname = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
            WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("invalid header name {name:?}: {e}"),
            }
        })?;
        let hval =
            reqwest::header::HeaderValue::from_bytes(&value).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("invalid header value for {name:?}: {e}"),
            })?;
        builder = builder.header(hname, hval);
    }

    if req.timeout_ns > 0 {
        builder = builder.timeout(std::time::Duration::from_nanos(req.timeout_ns));
    }

    if !req.body.is_empty() {
        builder = builder.body(req.body);
    }

    let resp = builder.send().map_err(http_classify_reqwest_err)?;
    let status = resp.status().as_u16();
    let headers: Vec<(String, Vec<u8>)> = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
        .collect();
    let body = resp.bytes().map_err(http_classify_reqwest_err)?.to_vec();
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

impl wasmos::host::http::Host for HostState {
    fn fetch(
        &mut self,
        req: HttpRequest,
    ) -> std::result::Result<HttpResponse, WasmosError> {
        http_fetch(req)
    }
}

// wasmos:runtime/types is a pure-type interface — no functions to
// serve. bindgen still emits a marker `Host` trait; implement it so
// the bindgen'd add_to_linker plumbing accepts the state type.
impl wasmos::runtime::types::Host for HostState {}

// tegmentum:common/errors is pulled in transitively via
// wasmos:runtime/types — same marker-only story.
impl tegmentum::common::errors::Host for HostState {}

// ---- helpers ----

impl HostState {
    /// Return the last-registered WamrInstance. Populated by
    /// `HostInstance::new`. Used by `Function::call` because the WIT
    /// signature doesn't thread the instance handle through.
    fn last_instance(&mut self) -> Option<&mut WamrInstance> {
        let rep = self.last_instance_rep?;
        // SAFETY: a resource rep + the correct type gives a
        // Resource<T> equivalent to what was pushed.
        let handle: Resource<WamrInstance> = Resource::new_borrow(rep);
        self.table.get_mut(&handle).ok()
    }
}

fn err(_: wasmtime::component::ResourceTableError) -> host::wamr::types::Error {
    host::wamr::types::Error {
        message: "resource lookup failed".into(),
        code: None,
    }
}

fn wt(_: wasmtime::component::ResourceTableError) -> wasmtime::Error {
    wasmtime::Error::msg("resource drop failed")
}

fn portable_err(e: WamrError) -> host::wamr::types::Error {
    host::wamr::types::Error {
        message: e.message,
        code: e.code,
    }
}

/// Register every host:wamr interface on a wasmtime component linker.
/// Companion to `wasmos_runtime::add_to_linker` — call from a
/// native embedder to serve adapter-wamr.wasm's `host:wamr` imports.
///
/// Also registers the ADR-0004 Layer-1 uniform host primitives
/// (`wasmos:host/timers` + `wasmos:host/http`) unconditionally.
/// adapter-wasm-cm's Layer-2 impls, or any perf-native adapter that
/// consumes the same primitives, always resolve them without checking
/// grants first — capability semantics live in the wasm adapter
/// above; the host owes the raw primitive.
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> anyhow::Result<()> {
    host::wamr::types::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::runtime::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::module::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::instance::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::native_symbols::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::wasi::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::aot::add_to_linker::<T, HostData>(linker, getter)?;
    // ADR 0004 Layer-1 uniform host primitives.
    wasmos::host::timers::add_to_linker::<T, HostData>(linker, getter)?;
    wasmos::host::http::add_to_linker::<T, HostData>(linker, getter)?;
    // ADR 0007 Layer-1 uniform WebSocket primitive.
    wasmos::host::websocket::add_to_linker::<T, HostData>(linker, getter)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// wasmos:host/websocket — Layer-1 uniform WebSocket primitive (ADR-0007).
//
// Sync body. Unlike the wasmtime-side impl in wasmos-runtime — which runs
// inside a tokio runtime and wraps every tungstenite call in
// `tokio::task::spawn_blocking` — this crate has no ambient tokio and its
// Host impls are sync. `tungstenite::connect` / `read` / `send` / `close`
// are called directly.
//
// The `connection` resource stores an `Arc<Mutex<WebSocket<...>>>` even
// though nothing here concurrently accesses it — wasmtime's
// `ResourceTable` requires stored types be `Send + Sync`, and
// `tungstenite::WebSocket<MaybeTlsStream<TcpStream>>` alone isn't `Sync`.
// The mutex is uncontended in practice.
//
// Frame semantics match the wasmtime-side impl:
// - `send` writes a single Text or Binary frame.
// - `recv` loops past control frames (Ping / Pong / raw Frame) — tungstenite
//   auto-responds to pings internally — and surfaces the next Text /
//   Binary data frame. A peer `Close` frame is reported as `io` with a
//   `websocket closed` prefix so callers can distinguish clean close from
//   transport failure by inspecting the message text (the shared error
//   taxonomy has no dedicated `closed` variant).
// - `close` queues the close frame; `AlreadyClosed` / `ConnectionClosed`
//   from tungstenite is treated as no-op success — the peer just beat us
//   to it. Note per RFC 6455 §5.5.1 a full close handshake requires
//   reading the peer's close ack after sending our own; this impl only
//   sends. Callers that need the ack must subsequently call `recv` and
//   observe the `closed` error. tungstenite's sync API doesn't drive the
//   response side of the handshake automatically.
// ---------------------------------------------------------------------------

use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};
use wasmos::host::websocket::{Frame as WsFrame, HostConnection as WsHostConnection};

type WsSocket = WebSocket<MaybeTlsStream<std::net::TcpStream>>;

/// Concrete storage behind the `wasmos:host/websocket/connection` resource
/// on the WAMR-native host. Wraps a sync `tungstenite::WebSocket` in an
/// `Arc<Mutex>` to satisfy wasmtime's Send + Sync requirement on
/// resource-table entries (see comment on the interface header). The
/// `Arc` isn't cloned by this impl — the mutex is uncontended.
pub struct WasmosWebsocketConnection {
    inner: std::sync::Arc<std::sync::Mutex<WsSocket>>,
}

impl WasmosWebsocketConnection {
    fn new(ws: WsSocket) -> Self {
        Self {
            inner: std::sync::Arc::new(std::sync::Mutex::new(ws)),
        }
    }
}

/// Classify a `tungstenite::Error` into the shared wasmos error
/// taxonomy — mirror of the wasmtime-side classifier in wasmos-runtime.
/// URL / HTTP handshake / protocol / UTF-8 errors are `invalid-argument`;
/// clean close and generic transport failure both land as `io` with a
/// distinguishing message prefix.
fn ws_classify_err(e: tungstenite::Error) -> WasmosError {
    use tungstenite::Error as TE;
    let (category, prefix) = match &e {
        TE::ConnectionClosed | TE::AlreadyClosed => (WasmosErrCat::Io, "websocket closed"),
        TE::Url(_) | TE::HttpFormat(_) | TE::Http(_) => {
            (WasmosErrCat::InvalidArgument, "websocket handshake")
        }
        TE::Protocol(_) => (WasmosErrCat::InvalidArgument, "websocket protocol"),
        TE::Utf8(_) => (WasmosErrCat::InvalidArgument, "websocket utf8"),
        _ => (WasmosErrCat::Io, "websocket io"),
    };
    WasmosError {
        category,
        message: format!("{prefix}: {e}"),
    }
}

fn ws_open(
    url: String,
    subprotocols: Option<Vec<String>>,
    headers: Option<Vec<(String, Vec<u8>)>>,
) -> std::result::Result<WasmosWebsocketConnection, WasmosError> {
    use tungstenite::client::IntoClientRequest;
    let mut req = url.as_str().into_client_request().map_err(ws_classify_err)?;
    // Subprotocols surface as a comma-separated `Sec-WebSocket-Protocol`
    // header per RFC 6455 §4.1.
    if let Some(protos) = subprotocols {
        if !protos.is_empty() {
            let joined = protos.join(", ");
            let val = tungstenite::http::HeaderValue::from_str(&joined).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("invalid subprotocol list {joined:?}: {e}"),
            })?;
            req.headers_mut().insert("sec-websocket-protocol", val);
        }
    }
    if let Some(hs) = headers {
        for (name, value) in hs {
            let hname = tungstenite::http::HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
                WasmosError {
                    category: WasmosErrCat::InvalidArgument,
                    message: format!("invalid header name {name:?}: {e}"),
                }
            })?;
            let hval = tungstenite::http::HeaderValue::from_bytes(&value).map_err(|e| {
                WasmosError {
                    category: WasmosErrCat::InvalidArgument,
                    message: format!("invalid header value for {name:?}: {e}"),
                }
            })?;
            req.headers_mut().insert(hname, hval);
        }
    }
    let (socket, _resp) = tungstenite::connect(req).map_err(ws_classify_err)?;
    Ok(WasmosWebsocketConnection::new(socket))
}

fn ws_send(
    conn: &WasmosWebsocketConnection,
    frame: WsFrame,
) -> std::result::Result<(), WasmosError> {
    let mut guard = conn.inner.lock().map_err(|_| WasmosError {
        category: WasmosErrCat::Internal,
        message: "websocket mutex poisoned".to_string(),
    })?;
    let msg = match frame {
        WsFrame::Text(s) => Message::text(s),
        WsFrame::Binary(b) => Message::binary(b),
    };
    guard.send(msg).map_err(ws_classify_err)
}

fn ws_recv(conn: &WasmosWebsocketConnection) -> std::result::Result<WsFrame, WasmosError> {
    let mut guard = conn.inner.lock().map_err(|_| WasmosError {
        category: WasmosErrCat::Internal,
        message: "websocket mutex poisoned".to_string(),
    })?;
    // Loop past ping / pong / raw-frame control frames — tungstenite
    // auto-responds to pings internally, but the `read` method still
    // surfaces the pong echo to the caller. Data frames stop the loop.
    loop {
        let msg = guard.read().map_err(ws_classify_err)?;
        match msg {
            Message::Text(s) => return Ok(WsFrame::Text(s.to_string())),
            Message::Binary(b) => return Ok(WsFrame::Binary(b.to_vec())),
            Message::Close(_) => {
                return Err(WasmosError {
                    category: WasmosErrCat::Io,
                    message: "websocket closed: peer sent close frame".to_string(),
                });
            }
            _ => continue,
        }
    }
}

fn ws_close(
    conn: &WasmosWebsocketConnection,
    code: Option<u16>,
    reason: Option<String>,
) -> std::result::Result<(), WasmosError> {
    let mut guard = conn.inner.lock().map_err(|_| WasmosError {
        category: WasmosErrCat::Internal,
        message: "websocket mutex poisoned".to_string(),
    })?;
    let close_frame = match (code, reason) {
        (None, None) => None,
        (code, reason) => Some(tungstenite::protocol::CloseFrame {
            code: tungstenite::protocol::frame::coding::CloseCode::from(code.unwrap_or(1000)),
            reason: reason.unwrap_or_default().into(),
        }),
    };
    // `close` queues the close frame on the outbound side. Full RFC-6455
    // §5.5.1 close handshake also requires reading the peer's close ack;
    // callers that need it call `recv` after `close` and expect the
    // `websocket closed` error from the loop above.
    match guard.close(close_frame) {
        Ok(()) => Ok(()),
        // Tungstenite returns AlreadyClosed if the peer initiated close
        // first — treat as no-op success from this side.
        Err(tungstenite::Error::AlreadyClosed | tungstenite::Error::ConnectionClosed) => Ok(()),
        Err(e) => Err(ws_classify_err(e)),
    }
}

// Interface-level Host trait — no top-level functions on
// `wasmos:host/websocket`, everything lives on the resource.
impl wasmos::host::websocket::Host for HostState {}

impl WsHostConnection for HostState {
    fn open(
        &mut self,
        url: String,
        subprotocols: Option<Vec<String>>,
        headers: Option<Vec<(String, Vec<u8>)>>,
    ) -> std::result::Result<Resource<WasmosWebsocketConnection>, WasmosError> {
        let conn = ws_open(url, subprotocols, headers)?;
        self.table.push(conn).map_err(|e| WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket resource table push: {e}"),
        })
    }

    fn send(
        &mut self,
        self_: Resource<WasmosWebsocketConnection>,
        frame: WsFrame,
    ) -> std::result::Result<(), WasmosError> {
        let conn = self.table.get(&self_).map_err(|e| WasmosError {
            category: WasmosErrCat::InvalidArgument,
            message: format!("websocket handle: {e}"),
        })?;
        ws_send(conn, frame)
    }

    fn recv(
        &mut self,
        self_: Resource<WasmosWebsocketConnection>,
    ) -> std::result::Result<WsFrame, WasmosError> {
        let conn = self.table.get(&self_).map_err(|e| WasmosError {
            category: WasmosErrCat::InvalidArgument,
            message: format!("websocket handle: {e}"),
        })?;
        ws_recv(conn)
    }

    fn close(
        &mut self,
        self_: Resource<WasmosWebsocketConnection>,
        code: Option<u16>,
        reason: Option<String>,
    ) -> std::result::Result<(), WasmosError> {
        let conn = self.table.get(&self_).map_err(|e| WasmosError {
            category: WasmosErrCat::InvalidArgument,
            message: format!("websocket handle: {e}"),
        })?;
        ws_close(conn, code, reason)
    }

    fn drop(
        &mut self,
        rep: Resource<WasmosWebsocketConnection>,
    ) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

// ---------------------------------------------------------------------------
// Unit tests — deferred native-symbol registration state machine.
//
// The store is process-global, so every test in this module locks a
// shared local Mutex to serialize itself against sibling tests (cargo
// runs test functions in parallel by default). The tests call
// `deferred_natives::reset_for_tests` at their top to defensively clear
// state that a previous test may have left behind.
//
// These tests are PURE RUST — they work in skeleton mode (default
// features, no WAMR link) and under `--features wamr` alike. In WAMR
// mode the drain additionally calls `wasm_runtime_register_natives`
// through the FFI; the assertions here don't reach into WAMR (that
// would need a live runtime), only into the state machine.
// ---------------------------------------------------------------------------

// Serializes every test in this crate that touches the process-global
// `deferred_natives::DEFERRED` store or the `dispatch::TABLE` HashMap.
// Both `deferred_natives_tests` and `dispatch_tests` mutate those
// stores; a per-mod lock would let a parallel test runner interleave
// a test from one mod with a test from the other and stomp on shared
// state. One crate-level lock avoids that.
#[cfg(test)]
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod deferred_natives_tests {
    use super::*;

    fn a_sig() -> NativeSignature {
        NativeSignature {
            params: vec![ValType::I32, ValType::I64],
            results: vec![ValType::I32],
        }
    }

    #[test]
    fn register_before_drain_stages_into_pending() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        assert_eq!(deferred_natives::pending_len(), 0);
        assert!(!deferred_natives::is_drained());

        deferred_natives::register("env", "foo", a_sig(), 42)
            .expect("register before drain must succeed");
        deferred_natives::register("env", "bar", a_sig(), 43)
            .expect("register before drain must succeed");

        assert_eq!(deferred_natives::pending_len(), 2);
        assert!(!deferred_natives::is_drained());
    }

    #[test]
    fn drain_flips_flag_and_clears_pending() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        deferred_natives::register("env", "foo", a_sig(), 1).expect("register");
        assert_eq!(deferred_natives::pending_len(), 1);

        deferred_natives::drain_into_wamr();

        assert!(deferred_natives::is_drained());
        assert_eq!(deferred_natives::pending_len(), 0);
    }

    #[test]
    fn register_after_drain_returns_err_with_specific_message() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        deferred_natives::drain_into_wamr();
        assert!(deferred_natives::is_drained());

        let err = deferred_natives::register("env", "foo", a_sig(), 1)
            .expect_err("register after drain must return Err");
        assert!(
            err.message.contains("must precede module load"),
            "expected 'must precede module load' in error, got: {}",
            err.message,
        );
    }

    #[test]
    fn drain_is_idempotent() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        deferred_natives::drain_into_wamr();
        deferred_natives::drain_into_wamr(); // must not panic
        assert!(deferred_natives::is_drained());
    }

    #[test]
    fn interior_nul_in_module_name_errors_without_touching_state() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        let err = deferred_natives::register("env\0bad", "foo", a_sig(), 1)
            .expect_err("interior NUL in module name must fail");
        assert!(
            err.message.contains("interior NUL"),
            "expected 'interior NUL' in error, got: {}",
            err.message,
        );
        // Bad-input rejection must not consume a pending slot.
        assert_eq!(deferred_natives::pending_len(), 0);
    }

    #[test]
    fn interior_nul_in_function_name_errors_without_touching_state() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        let err = deferred_natives::register("env", "foo\0bad", a_sig(), 1)
            .expect_err("interior NUL in function name must fail");
        assert!(err.message.contains("interior NUL"));
        assert_eq!(deferred_natives::pending_len(), 0);
    }
}

// ---------------------------------------------------------------------------
// Unit tests — dispatch table state machine.
//
// Pure-Rust tests exercising the CallbackId → closure map plus the
// `native_symbol_register_with_dispatch` combined-registration surface.
// End-to-end trampoline invocation requires a live WAMR runtime instance
// hosting a wasm module that imports the registered symbol — see the
// `dispatch_trampoline.rs` integration test for the compile-time contract,
// and adapter-wamr's `websocket_sandwich_wamr` sandwich test for the
// higher-level runtime verification of the register path.
//
// Same TEST_LOCK story as `deferred_natives_tests` — the dispatch table
// is process-global; concurrent unit tests would stomp on each other
// without serialization.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use std::sync::Arc;

    fn reset() {
        dispatch::clear_for_tests();
        deferred_natives::reset_for_tests();
    }

    fn a_sig_no_args_i32_ret() -> NativeSignature {
        NativeSignature {
            params: vec![],
            results: vec![ValType::I32],
        }
    }

    #[test]
    fn dispatch_install_and_get_round_trip() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        assert_eq!(dispatch::len(), 0);
        assert!(!dispatch::contains(7));

        let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let called_c = called.clone();
        dispatch_install(7, a_sig_no_args_i32_ret(), move |_args| {
            called_c.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![WamrValue::I32(42)])
        });

        assert_eq!(dispatch::len(), 1);
        assert!(dispatch::contains(7));

        // Round-trip the entry: retrieve, invoke, verify.
        let entry = dispatch::get(7).expect("entry should exist");
        assert_eq!(entry.signature.params.len(), 0);
        assert_eq!(entry.signature.results.len(), 1);
        let out = (entry.callback)(&[]).expect("closure ok");
        assert_eq!(out, vec![WamrValue::I32(42)]);
        assert!(called.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn dispatch_remove_drops_entry_and_reports_prior_presence() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        dispatch_install(1, a_sig_no_args_i32_ret(), |_| Ok(vec![WamrValue::I32(0)]));
        assert!(dispatch::contains(1));

        assert!(dispatch_remove(1), "first remove reports presence");
        assert!(!dispatch::contains(1));
        assert!(!dispatch_remove(1), "second remove reports absence");
    }

    #[test]
    fn dispatch_install_replaces_existing_entry() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        dispatch_install(9, a_sig_no_args_i32_ret(), |_| Ok(vec![WamrValue::I32(1)]));
        dispatch_install(9, a_sig_no_args_i32_ret(), |_| Ok(vec![WamrValue::I32(2)]));
        assert_eq!(dispatch::len(), 1);

        let entry = dispatch::get(9).unwrap();
        let out = (entry.callback)(&[]).unwrap();
        assert_eq!(out, vec![WamrValue::I32(2)], "later install wins");
    }

    #[test]
    fn register_with_dispatch_populates_both_stores() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        let rt = WamrRuntime { _private: () };
        native_symbol_register_with_dispatch(
            &rt,
            "env",
            "returns_seven",
            a_sig_no_args_i32_ret(),
            123,
            |_args| Ok(vec![WamrValue::I32(7)]),
        )
        .expect("register + install");

        assert_eq!(deferred_natives::pending_len(), 1, "symbol staged");
        assert!(dispatch::contains(123), "dispatch entry installed");

        let entry = dispatch::get(123).unwrap();
        let out = (entry.callback)(&[]).unwrap();
        assert_eq!(out, vec![WamrValue::I32(7)]);
    }

    #[test]
    fn register_with_dispatch_rolls_back_on_symbol_error() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        // Force the deferred store past the drain checkpoint so the
        // symbol register step will fail.
        deferred_natives::drain_into_wamr();
        assert!(deferred_natives::is_drained());

        let rt = WamrRuntime { _private: () };
        let err = native_symbol_register_with_dispatch(
            &rt,
            "env",
            "too_late",
            a_sig_no_args_i32_ret(),
            77,
            |_| Ok(vec![WamrValue::I32(0)]),
        )
        .expect_err("after-drain register must fail");
        assert!(
            err.message.contains("must precede module load"),
            "unexpected error: {}",
            err.message,
        );

        // Rollback: the dispatch entry MUST NOT linger after the
        // register failure — a caller who retries with the same id
        // (unlikely, but possible in test cleanup) shouldn't hit
        // stale state.
        assert!(
            !dispatch::contains(77),
            "dispatch entry must be rolled back on register-symbol error",
        );
    }
}

// ---------------------------------------------------------------------------
// Unit tests — signature-string parser + writer round-trip for the extended
// sig codes (`*~` for Bytes, `$` for String). Pure-Rust; the writer +
// parser both live in `deferred_natives` and touch nothing WAMR-specific.
//
// The dispatch trampoline itself (which decodes the RAW-ABI u64 slot
// array using the parsed signature) needs a live WAMR interpreter to
// exercise — coverage for that path lives in adapter-wamr's higher-level
// sandwich tests once a caller with a non-empty signature exists. Here
// we assert the writer+parser contract so the moment a caller shows up,
// the sig they emit round-trips through this crate faithfully.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod signature_tests {
    use super::*;

    fn params(v: Vec<ValType>) -> NativeSignature {
        NativeSignature {
            params: v,
            results: Vec::new(),
        }
    }
    fn params_ret(p: Vec<ValType>, r: ValType) -> NativeSignature {
        NativeSignature {
            params: p,
            results: vec![r],
        }
    }

    #[test]
    fn writer_emits_paired_star_tilde_and_dollar_codes() {
        // Bytes + String share the params slot; the writer must emit
        // `*~` (pair) and `$` (single) without any separator.
        let s = deferred_natives::signature_string(&params(vec![ValType::Bytes, ValType::String]))
            .expect("writer accepts Bytes/String in params");
        assert_eq!(s.to_str().unwrap(), "(*~$)");

        // Mixed primitives + extended codes stay grouped by param order.
        let s = deferred_natives::signature_string(&params_ret(
            vec![ValType::I32, ValType::Bytes, ValType::String, ValType::I64],
            ValType::I32,
        ))
        .expect("writer accepts mixed params");
        assert_eq!(s.to_str().unwrap(), "(i*~$I)i");
    }

    #[test]
    fn writer_rejects_bytes_or_string_in_result_slot() {
        // The dispatch surface returns primitives only — output buffers
        // are a caller-supplied convention. Writer must reject.
        let err =
            deferred_natives::signature_string(&params_ret(vec![], ValType::Bytes)).expect_err(
                "writer must reject Bytes in result slot",
            );
        assert!(
            err.message.contains("parameter-only"),
            "unexpected err: {}",
            err.message,
        );
        let err = deferred_natives::signature_string(&params_ret(vec![], ValType::String))
            .expect_err("writer must reject String in result slot");
        assert!(
            err.message.contains("parameter-only"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_round_trips_extended_signature_no_return() {
        // The classic exercise: (*~$) — one Bytes param followed by one
        // String param, no return. Establishes the parity between what
        // the writer emits and what the parser accepts.
        let sig = deferred_natives::parse_signature_string("(*~$)")
            .expect("parser accepts (*~$)");
        assert_eq!(sig.params, vec![ValType::Bytes, ValType::String]);
        assert!(sig.results.is_empty(), "no return type expected");
    }

    #[test]
    fn parser_round_trips_via_writer_for_mixed_signature() {
        // Belt-and-suspenders: writer emits, parser reads back the
        // SAME NativeSignature. Guards against future drift where one
        // side learns a new code but the other doesn't.
        let original = NativeSignature {
            params: vec![
                ValType::I32,
                ValType::Bytes,
                ValType::F64,
                ValType::String,
                ValType::I64,
            ],
            results: vec![ValType::F32],
        };
        let s = deferred_natives::signature_string(&original).expect("writer");
        let parsed =
            deferred_natives::parse_signature_string(s.to_str().unwrap()).expect("parser");
        assert_eq!(parsed.params, original.params);
        assert_eq!(parsed.results, original.results);
    }

    #[test]
    fn parser_rejects_bare_star_with_specific_message() {
        // `*` without a following `~` is the guidance's canonical
        // grammar error; the message must call out that `*` must pair
        // with `~` so a caller doesn't guess.
        let err = deferred_natives::parse_signature_string("(*)")
            .expect_err("bare `*` must fail");
        assert!(
            err.message.contains("`*` must be followed by `~`"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_rejects_bare_tilde_with_specific_message() {
        // A `~` in any position other than immediately after `*` is a
        // grammar violation. Two placements to test: leading (before
        // any `*`) and trailing (after some other code).
        let err = deferred_natives::parse_signature_string("(~)")
            .expect_err("bare `~` must fail");
        assert!(
            err.message.contains("`~` only valid after `*`"),
            "unexpected err: {}",
            err.message,
        );
        let err = deferred_natives::parse_signature_string("($~)")
            .expect_err("`~` after `$` must fail");
        assert!(
            err.message.contains("`~` only valid after `*`"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_rejects_bytes_string_in_result_slot() {
        // Symmetry with the writer — `*` / `$` after `)` are
        // parameter-only.
        let err = deferred_natives::parse_signature_string("()*~")
            .expect_err("`*~` in return position must fail");
        assert!(
            err.message.contains("result position"),
            "unexpected err: {}",
            err.message,
        );
        let err = deferred_natives::parse_signature_string("()$")
            .expect_err("`$` in return position must fail");
        assert!(
            err.message.contains("result position"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_rejects_externref_r_with_specific_message() {
        // `r` is deferred (no adapter-wamr caller); the parser must
        // surface a clear "not supported" message rather than silently
        // producing garbage.
        let err = deferred_natives::parse_signature_string("(r)")
            .expect_err("`r` must fail");
        assert!(
            err.message.contains("externref"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_rejects_structural_errors() {
        // Missing `(`, missing `)`, and trailing garbage after result.
        assert!(deferred_natives::parse_signature_string("i)").is_err());
        assert!(deferred_natives::parse_signature_string("(i").is_err());
        assert!(deferred_natives::parse_signature_string("(i)ii").is_err());
    }

    #[test]
    fn parser_accepts_empty_params_and_no_return() {
        let sig = deferred_natives::parse_signature_string("()")
            .expect("empty sig must parse");
        assert!(sig.params.is_empty());
        assert!(sig.results.is_empty());
    }

    #[test]
    fn crate_root_reexport_of_parse_signature_string_is_reachable() {
        // Guardrail: parse_signature_string is publicly re-exported
        // at the crate root for downstream embedders. Prove the
        // re-export resolves so a downstream `host_wamr::…` path
        // stays valid.
        let sig: NativeSignature = crate::parse_signature_string("(*~$)i").expect("re-export");
        assert_eq!(sig.params.len(), 2);
        assert_eq!(sig.results, vec![ValType::I32]);
    }
}
