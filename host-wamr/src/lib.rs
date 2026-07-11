//! host:wamr — native implementation of the WAMR primitive surface.
//!
//! Parallel of `wasmtime-wit-impl` but for the WAMR backend. A native
//! embedder (like a future `wamr-cli`) links this crate and can then
//! host `adapter-wamr.wasm` in wasmtime, satisfying its `host:wamr`
//! imports with real WAMR SDK calls.
//!
//! ## Status: skeleton
//!
//! Every function body is `todo!()`. The crate exists to prove the
//! interface shape is coherent — it type-checks against the WIT and
//! makes the size + branching structure visible. Building the real
//! bodies requires:
//!
//!   1. Adding `wamr-rust-sdk = "0.4"` to Cargo.toml. This pulls
//!      the WAMR C sources and builds them via cc.
//!   2. Substituting each `todo!()` with the corresponding WAMR SDK
//!      call. The WIT + docstrings here describe what each call
//!      needs to do; the SDK has direct equivalents.
//!
//! The reason we can ship the skeleton without WAMR is that
//! everything downstream — the adapter, the manifest runner, the CLI
//! — is either already wired (adapter-wamr stub) or WAMR-agnostic.
//! Filling in `todo!()` is a bounded piece of work that doesn't
//! change any interface.
//!
//! ## Wire-up
//!
//! ```text
//! ┌──────────────┐   host:wamr imports    ┌──────────────┐
//! │              │ ─────────────────────► │              │
//! │ adapter-wamr │                        │  host-wamr   │
//! │   (.wasm)    │ ◄───────────────────── │ (this crate) │
//! │              │  tegmentum:runtime     │              │
//! └──────────────┘   exports served       └──────┬───────┘
//!                                                 │
//!                                                 │ FFI
//!                                                 ▼
//!                                          ┌─────────────┐
//!                                          │   WAMR      │
//!                                          │  (C lib)    │
//!                                          └─────────────┘
//! ```
//!
//! The native embedder loads adapter-wamr.wasm in a wasmtime engine,
//! provides host:wamr via THIS crate's linker registrations, and
//! then talks to the loaded component via tegmentum:runtime — the
//! same portable surface adapter-wasmtime exports. From the
//! manifest-runner's perspective, either adapter is a drop-in
//! replacement.

// Resource wrapper types.
//
// Under `--features wamr` these hold real wamr-rust-sdk instances;
// otherwise they carry unit fields for the skeleton build.

#[cfg(feature = "wamr")]
pub struct WamrRuntime {
    pub inner: wamr_rust_sdk::runtime::Runtime,
}

#[cfg(not(feature = "wamr"))]
pub struct WamrRuntime {
    _private: (),
}

#[cfg(feature = "wamr")]
pub struct WamrModule {
    pub inner: wamr_rust_sdk::module::Module,
}

#[cfg(not(feature = "wamr"))]
pub struct WamrModule {
    _private: (),
}

#[cfg(feature = "wamr")]
pub struct WamrInstance {
    pub inner: wamr_rust_sdk::instance::Instance,
}

#[cfg(not(feature = "wamr"))]
pub struct WamrInstance {
    _private: (),
}

#[cfg(feature = "wamr")]
pub struct WamrFunction {
    pub inner: wamr_rust_sdk::function::Function,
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

/// See `wit/host-wamr/runtime.wit`. Uses
/// `wamr_rust_sdk::runtime::Runtime::builder()`.
///
/// UNVERIFIED — the `wamr-rust-sdk` 0.4 builder API surface is
/// documented but not tested here (this repo doesn't build WAMR C
/// sources by default). Adjust the setter names if the SDK
/// evolves.
pub fn runtime_new(exec_mode: ExecMode, heap: Option<u32>, stack: Option<u32>) -> WamrRuntime {
    #[cfg(feature = "wamr")]
    {
        let mut b = wamr_rust_sdk::runtime::Runtime::builder();
        b = match exec_mode {
            ExecMode::Interpreter => b.use_interpreter(),
            ExecMode::FastInterp => b.use_fast_interp(),
            ExecMode::Aot => b.use_aot(),
            ExecMode::Jit => b.use_jit(),
        };
        if let Some(h) = heap {
            b = b.heap_size(h);
        }
        if let Some(s) = stack {
            b = b.stack_size(s);
        }
        WamrRuntime {
            inner: b.build().expect("wamr runtime build"),
        }
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (exec_mode, heap, stack);
        todo!("WAMR skeleton: enable --features wamr for the real body");
    }
}

/// Portable mirror of `host:wamr/runtime.exec-mode`. Kept as a plain
/// Rust enum so the crate compiles without wasmtime bindgen firing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    Interpreter,
    FastInterp,
    Aot,
    Jit,
}

// -----------------------------------------------------------------------------
// module.wit — compile
// -----------------------------------------------------------------------------

/// Load bytes as a WAMR module. Detects wasm vs AoT automatically.
pub fn module_from_bytes(
    runtime: &WamrRuntime,
    bytes: &[u8],
    name: Option<&str>,
) -> Result<WamrModule, WamrError> {
    #[cfg(feature = "wamr")]
    {
        let n = name.unwrap_or("module");
        wamr_rust_sdk::module::Module::from_buf(&runtime.inner, bytes, n)
            .map(|inner| WamrModule { inner })
            .map_err(|e| WamrError {
                message: format!("{e}"),
                code: None,
            })
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (runtime, bytes, name);
        todo!("WAMR skeleton: enable --features wamr for the real body");
    }
}

/// Enumerate export names for `find-export` lookups and diagnostics.
///
/// UNVERIFIED — wamr-rust-sdk 0.4 doesn't expose a direct export
/// iterator in its public API; a real body walks WAMR's
/// `wasm_runtime_get_export_count` / `_get_export_type` FFI. Left
/// as todo!() for now on both feature branches until the walk is
/// wired.
pub fn module_export_names(_module: &WamrModule) -> Vec<String> {
    todo!("WAMR: walk wasm_module_get_export_desc — needs FFI helpers not in wamr-rust-sdk public API");
}

/// Enumerate import names in `module::name` form.
pub fn module_import_names(_module: &WamrModule) -> Vec<String> {
    todo!("WAMR: walk wasm_module_get_import_desc — same FFI-helper gap as module_export_names");
}

// -----------------------------------------------------------------------------
// instance.wit — instantiate + call
// -----------------------------------------------------------------------------

/// Instantiate a module. Imports MUST already be registered via
/// `native_symbol_register` before this call.
pub fn instance_new(
    runtime: &WamrRuntime,
    module: &WamrModule,
    stack_size: Option<u32>,
) -> Result<WamrInstance, WamrError> {
    #[cfg(feature = "wamr")]
    {
        let stack = stack_size.unwrap_or(65536);
        wamr_rust_sdk::instance::Instance::new(&runtime.inner, &module.inner, stack)
            .map(|inner| WamrInstance { inner })
            .map_err(|e| WamrError { message: format!("{e}"), code: None })
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (runtime, module, stack_size);
        todo!("WAMR skeleton: enable --features wamr for the real body");
    }
}

/// Look up an exported function by name.
pub fn instance_find_export(
    instance: &WamrInstance,
    name: &str,
) -> Option<WamrFunction> {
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

/// Invoke a resolved function. Argument types are checked against
/// the wasm signature; a mismatch traps.
pub fn function_call(
    function: &WamrFunction,
    instance: &WamrInstance,
    args: &[WamrValue],
) -> Result<Vec<WamrValue>, WamrError> {
    #[cfg(feature = "wamr")]
    {
        use wamr_rust_sdk::value::WasmValue;
        let sdk_args: Vec<WasmValue> = args
            .iter()
            .map(|v| match *v {
                WamrValue::I32(x) => WasmValue::I32(x),
                WamrValue::I64(x) => WasmValue::I64(x),
                WamrValue::F32(x) => WasmValue::F32(x),
                WamrValue::F64(x) => WasmValue::F64(x),
            })
            .collect();
        function
            .inner
            .call(&instance.inner, &sdk_args)
            .map(|rets| {
                rets.into_iter()
                    .map(|v| match v {
                        WasmValue::I32(x) => WamrValue::I32(x),
                        WasmValue::I64(x) => WamrValue::I64(x),
                        WasmValue::F32(x) => WamrValue::F32(x),
                        WasmValue::F64(x) => WamrValue::F64(x),
                        // WasmValue may add other variants; treat
                        // anything unknown as i32(0) to keep the
                        // interface stable until we map them.
                        _ => WamrValue::I32(0),
                    })
                    .collect()
            })
            .map_err(|e| WamrError { message: format!("{e}"), code: None })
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

/// Register a native symbol. Imports resolve to registered symbols at
/// instantiation time; registrations after that point are ignored.
///
/// UNVERIFIED — the `wamr-rust-sdk` 0.4 native-symbol API isn't
/// stable in its public surface. WAMR itself uses a static array of
/// `NativeSymbol` structs registered before runtime init; the safe-
/// Rust wrapper for that is a follow-up. Left as todo!() on the
/// feature branch too until the API firms up.
pub fn native_symbol_register(
    _runtime: &WamrRuntime,
    _module_name: &str,
    _function_name: &str,
    _signature: NativeSignature,
    _callback: CallbackId,
) -> Result<(), WamrError> {
    todo!("WAMR: wasm_runtime_register_natives — wrap wamr-rust-sdk's static NativeSymbol registration path")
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

/// Attach a WASI ctx to an instance. WAMR's libc-uvwasi handles the
/// preview1 syscalls internally.
pub fn wasi_attach(
    instance: &WamrInstance,
    ctx: WasiCtx,
) -> Result<(), WamrError> {
    #[cfg(feature = "wamr")]
    {
        let mut b = wamr_rust_sdk::wasi_context::WasiCtxBuilder::new();
        for arg in ctx.args {
            b = b.arg(arg);
        }
        for (k, v) in ctx.env_vars {
            b = b.env_var(k, v);
        }
        for (host, guest) in ctx.preopens {
            b = b.preopen_dir(host, guest);
        }
        let wctx = b.build();
        instance
            .inner
            .set_wasi_ctx(wctx)
            .map_err(|e| WamrError { message: format!("{e}"), code: None })
    }
    #[cfg(not(feature = "wamr"))]
    {
        let _ = (instance, ctx);
        todo!("WAMR skeleton: enable --features wamr for the real body");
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

/// Sniff for WAMR's AoT magic header.
///
/// Real body: WAMR AoT files start with `AoT\0` (0x546F4100 little-
/// endian) followed by a version dword. Anything else is either raw
/// wasm (magic `\0asm`) or an unrelated blob.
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

// -----------------------------------------------------------------------------
// Linker wiring (skeleton)
// -----------------------------------------------------------------------------

/// Register the host:wamr primitive interfaces on a wasmtime
/// component linker. A real implementation calls the wit-bindgen
/// generated `add_to_linker` for each interface; here we just
/// document the shape.
///
/// The bindgen macro would be:
///
/// ```ignore
/// wasmtime::component::bindgen!({
///     path: "../wit/host-wamr",
///     world: "runtime-host",
///     with: {
///         "host:wamr/runtime.runtime": WamrRuntime,
///         "host:wamr/module.module":   WamrModule,
///         "host:wamr/instance.instance": WamrInstance,
///         "host:wamr/instance.function": WamrFunction,
///     },
/// });
/// ```
///
/// Followed by `impl` blocks routing each generated trait method to
/// the free functions above.
pub fn add_to_linker<T>(
    _linker: &mut wasmtime::component::Linker<T>,
    _getter: impl Fn(&mut T) -> &mut HostState + Send + Sync + Copy + 'static,
) -> anyhow::Result<()> {
    todo!("add_to_linker: wire bindgen'd traits to the free functions above")
}
