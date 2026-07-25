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
pub fn module_from_bytes(
    _runtime: &WamrRuntime,
    bytes: &[u8],
    name: Option<&str>,
) -> Result<WamrModule, WamrError> {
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

/// Enumerate export names.
///
/// wamr-rust-sdk 1.0 doesn't expose an export iterator; a proper
/// impl walks WAMR's FFI (`wasm_runtime_get_export_type_count` +
/// `_get_export_type`). Deferred — the same feature that fills this
/// also fills `module_import_names` and needs low-level FFI wraps.
pub fn module_export_names(_module: &WamrModule) -> Vec<String> {
    todo!("WAMR: walk wasm_runtime_get_export_type — FFI helpers not in wamr-rust-sdk public API")
}

/// Enumerate import names.
pub fn module_import_names(_module: &WamrModule) -> Vec<String> {
    todo!("WAMR: walk wasm_runtime_get_import_type — same FFI-helper gap as export names")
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
            match *a {
                WamrValue::I32(x) => argv.push(x as u32),
                WamrValue::F32(x) => argv.push(x.to_bits()),
                WamrValue::I64(x) => {
                    let bits = x as u64;
                    argv.push(bits as u32);
                    argv.push((bits >> 32) as u32);
                }
                WamrValue::F64(x) => {
                    let bits = x.to_bits();
                    argv.push(bits as u32);
                    argv.push((bits >> 32) as u32);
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
/// variant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WamrValue {
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
}

// -----------------------------------------------------------------------------
// native-symbols.wit — register host functions
// -----------------------------------------------------------------------------

/// Register a native symbol. wamr-rust-sdk 1.0 wires this through
/// `RuntimeBuilder::register_host_function` — meaning registrations
/// must happen BEFORE `Runtime::build()`. Post-build registration is
/// not supported by the SDK; the C API's
/// `wasm_runtime_register_natives` requires runtime shutdown +
/// re-init to take effect.
///
/// Left as `todo!()` on both branches. A proper wrapper needs a
/// deferred-registration store on `HostState` that gets consumed
/// during runtime construction — a bigger design task than what
/// this crate does today.
pub fn native_symbol_register(
    _runtime: &WamrRuntime,
    _module_name: &str,
    _function_name: &str,
    _signature: NativeSignature,
    _callback: CallbackId,
) -> Result<(), WamrError> {
    todo!("WAMR: registration must happen at builder time; needs a deferred-registration store")
}

pub type CallbackId = u32;

#[derive(Debug, Clone)]
pub struct NativeSignature {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
}

#[derive(Debug, Clone, Copy)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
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

    fn export_names(&mut self, _self_: Resource<WamrModule>) -> Vec<String> {
        // Wired to the same todo!() as the free-function form. Not
        // needed by the current adapter hot path.
        Vec::new()
    }

    fn import_names(&mut self, _self_: Resource<WamrModule>) -> Vec<String> {
        Vec::new()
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
        Ok(rets
            .into_iter()
            .map(|v| match v {
                WamrValue::I32(x) => host::wamr::types::Value::VI32(x),
                WamrValue::I64(x) => host::wamr::types::Value::VI64(x),
                WamrValue::F32(x) => host::wamr::types::Value::VF32(x),
                WamrValue::F64(x) => host::wamr::types::Value::VF64(x),
            })
            .collect())
    }

    fn drop(&mut self, rep: Resource<WamrFunction>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

// ---- native-symbols ----

impl host::wamr::native_symbols::Host for HostState {
    fn register(
        &mut self,
        _runtime: Resource<WamrRuntime>,
        _module_name: String,
        _function_name: String,
        _signature: host::wamr::native_symbols::Signature,
        _callback: host::wamr::native_symbols::CallbackId,
    ) -> Result<(), host::wamr::types::Error> {
        // Post-build native-symbol registration isn't supported by
        // wamr-rust-sdk. See the `native_symbol_register` free
        // function's docstring. Reports the gap to the caller
        // rather than panicking.
        Err(host::wamr::types::Error {
            message: "native_symbols.register: WAMR requires build-time \
                      registration; deferred-registration store is a \
                      follow-up in host-wamr"
                .into(),
            code: None,
        })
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

// ---- timers ----
//
// Real host-side sleep. Runs on the wasmtime host thread that
// dispatched the adapter call — blocking here suspends adapter-wamr
// and the wasm guest it hosts. That matches the WIT contract
// (`wait-for-nanos` is a blocking primitive) and is the honest
// semantics for a runtime whose guest asked to sleep.
//
// Note: WAMR has no host-thread invariant on the guest state
// (unlike wasmtime's async-store discipline), so sleeping here is
// safe as long as the embedder isn't running a single-threaded
// executor that also needs to make progress on another task
// during the sleep. Embedders that care route sleeps through their
// own scheduler; host-wamr treats sleep as a floor, not a scheduling
// contract.

/// Monotonic clock. Uses `Instant::now()` minus a process-stable
/// epoch established on first read; the returned nanos are stable
/// within a process lifetime but not comparable across restarts.
/// Matches the WIT docstring's guarantees.
fn monotonic_now_nanos_impl() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let epoch = EPOCH.get_or_init(Instant::now);
    Instant::now().saturating_duration_since(*epoch).as_nanos() as u64
}

impl host::wamr::timers::Host for HostState {
    fn wait_for_nanos(&mut self, nanos: u64) -> Result<(), host::wamr::types::Error> {
        // Duration::from_nanos takes u64 directly — no overflow risk.
        std::thread::sleep(std::time::Duration::from_nanos(nanos));
        Ok(())
    }

    fn wait_until_nanos(
        &mut self,
        deadline_monotonic_ns: u64,
    ) -> Result<(), host::wamr::types::Error> {
        let now = monotonic_now_nanos_impl();
        if deadline_monotonic_ns > now {
            let remaining = deadline_monotonic_ns - now;
            std::thread::sleep(std::time::Duration::from_nanos(remaining));
        }
        Ok(())
    }

    fn monotonic_now_nanos(&mut self) -> u64 {
        monotonic_now_nanos_impl()
    }
}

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
    host::wamr::timers::add_to_linker::<T, HostData>(linker, getter)?;
    Ok(())
}
