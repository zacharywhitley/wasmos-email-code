//! Portable free-function surface over the WAMR SDK.
//!
//! Every function here is one of two shapes: either it wraps a
//! `wamr-rust-sdk` call (module load, instance construction, function
//! call, WASI ctx attach) behind a small `WamrError`-flavored API, or
//! it walks raw `wamr-sys` FFI where the SDK doesn't expose what we
//! need (export/import iteration, AoT magic sniff). Both shapes are
//! gated on `feature = "wamr"`; the skeleton build turns each body into
//! a `todo!()` (or a graceful empty return) so the crate compiles
//! without linking WAMR's C sources.
//!
//! The bindgen'd `impl host::wamr::… for HostState` blocks in
//! `wit_impls.rs` all thin-wrap these free functions — the split keeps
//! the WIT-facing marshalling separate from the SDK-touching bodies so
//! either side can move without churning the other.
//!
//! Runs the drain of `natives::deferred_natives` before each
//! `module_from_bytes` and `instance_new` so any native-symbol
//! registration staged by the guest reaches WAMR's import-link check
//! at instantiation time.

use crate::deferred_natives;
#[cfg(feature = "wamr")]
use crate::{ensure_thread_env, GlobalRuntime, GLOBAL_RUNTIME};
use crate::{WamrFunction, WamrInstance, WamrModule, WamrRuntime};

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
                    std::ffi::CStr::from_ptr(it.name)
                        .to_string_lossy()
                        .into_owned()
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
        let inst =
            wamr_rust_sdk::instance::Instance::new(rt, &module.inner, stack).map_err(map_err)?;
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
                        message: "function_call: Bytes/String args are not supported for wasm \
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
            let exec_env = wamr_sys::wasm_runtime_get_exec_env_singleton(function.inst_ptr as _);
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
                let code =
                    unsafe { wamr_sys::wasm_runtime_get_wasi_exit_code(function.inst_ptr as _) };
                unsafe {
                    wamr_sys::wasm_runtime_clear_exception(function.inst_ptr as _);
                }
                return Ok(vec![WamrValue::I32(code as i32)]);
            }
            return Err(WamrError {
                message: msg,
                code: None,
            });
        }
        // Decode results per WAMR's result-type reflection. Each
        // result claims 1 or 2 argv u32 slots depending on width:
        //   - I32 / F32 → 1 slot
        //   - I64 / F64 → 2 slots (low, high)
        // The argv buffer was populated in-place by
        // wasm_runtime_call_wasm — args and returns share it. Slots
        // are consumed sequentially from index 0.
        let result_count = unsafe {
            wamr_sys::wasm_func_get_result_count(function.inner_raw(), function.inst_ptr as _)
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
            let joined: Vec<String> = ctx
                .env_vars
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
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
pub(crate) fn map_err(e: wamr_rust_sdk::RuntimeError) -> WamrError {
    WamrError {
        message: format!("{e}"),
        code: None,
    }
}
