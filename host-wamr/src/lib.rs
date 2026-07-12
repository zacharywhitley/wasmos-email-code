//! host:wamr — native implementation of the WAMR primitive surface.
//!
//! Parallel of `wasmtime-wit-impl` but for the WAMR backend. A native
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

#[cfg(not(feature = "wamr"))]
pub struct WamrModule {
    _private: (),
}

#[cfg(feature = "wamr")]
pub struct WamrInstance {
    inner: wamr_rust_sdk::instance::Instance,
}

#[cfg(not(feature = "wamr"))]
pub struct WamrInstance {
    _private: (),
}

#[cfg(feature = "wamr")]
pub struct WamrFunction {
    inner: wamr_rust_sdk::function::Function,
}

#[cfg(not(feature = "wamr"))]
pub struct WamrFunction {
    _private: (),
}

/// State passed to wasmtime's linker for host:wamr registration.
/// Matches the shape of `wasmtime_wit_impl::HostState` — a
/// `ResourceTable` for wasm-facing resource handles and enough
/// context to look them up.
pub struct HostState {
    pub table: wasmtime::component::ResourceTable,
}

impl HostState {
    pub fn new() -> Self {
        HostState { table: wasmtime::component::ResourceTable::new() }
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
        wamr_rust_sdk::function::Function::find_export_func(&instance.inner, name)
            .ok()
            .map(|inner| WamrFunction { inner })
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
    instance: &WamrInstance,
    args: &[WamrValue],
) -> Result<Vec<WamrValue>, WamrError> {
    #[cfg(feature = "wamr")]
    {
        use wamr_rust_sdk::value::WasmValue;
        let params: Vec<WasmValue> = args
            .iter()
            .map(|v| match *v {
                WamrValue::I32(x) => WasmValue::I32(x),
                WamrValue::I64(x) => WasmValue::I64(x),
                WamrValue::F32(x) => WasmValue::F32(x),
                WamrValue::F64(x) => WasmValue::F64(x),
            })
            .collect();
        // wamr-rust-sdk 1.0 returns a SINGLE WasmValue (single-result
        // functions only — multi-value returns aren't wrapped yet).
        // Lift to a Vec at the WIT boundary so our value type stays
        // list<value>-shaped like adapter-wasmtime.
        let ret = function
            .inner
            .call(&instance.inner, &params)
            .map_err(map_err)?;
        let mapped = match ret {
            WasmValue::I32(x) => WamrValue::I32(x),
            WasmValue::I64(x) => WamrValue::I64(x),
            WasmValue::F32(x) => WamrValue::F32(x),
            WasmValue::F64(x) => WamrValue::F64(x),
            // Void → return empty Vec.
            WasmValue::Void => return Ok(Vec::new()),
            // V128 truncated to low i64 — portable value has no v128.
            WasmValue::V128(x) => WamrValue::I64(x as i64),
        };
        Ok(vec![mapped])
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (function, instance, args);
        todo!("WAMR skeleton: enable --features wamr for the real body");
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

/// Attach a WASI ctx to an instance. wamr-rust-sdk 1.0 sets the
/// WASI ctx on the MODULE before instantiation (not on the
/// instance) — the SDK's ownership model doesn't allow post-
/// instantiation attach.
///
/// Since our WIT signature receives the instance, we can't call
/// SDK's `Module::set_wasi_ctx` here (module already consumed by
/// Instance::new). Practical adapter callers should pass WASI args
/// as bootstrap-time metadata and have adapter-wamr apply them
/// BEFORE from_component. Left todo!() with a clear pointer to
/// the design gap.
pub fn wasi_attach(_instance: &WamrInstance, _ctx: WasiCtx) -> Result<(), WamrError> {
    todo!("WAMR: WASI ctx must be set on Module pre-instantiation, not Instance post-hoc")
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

/// Register the host:wamr primitive interfaces on a wasmtime
/// component linker. A real implementation calls the wit-bindgen
/// generated `add_to_linker` for each interface; here we just
/// document the shape.
///
/// See the bindgen sketch in the crate-level module docs.
pub fn add_to_linker<T>(
    _linker: &mut wasmtime::component::Linker<T>,
    _getter: impl Fn(&mut T) -> &mut HostState + Send + Sync + Copy + 'static,
) -> anyhow::Result<()> {
    todo!("add_to_linker: wire bindgen'd traits to the free functions above")
}
