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

// Placeholder types — a real implementation swaps these for wrappers
// around wamr-rust-sdk types (`Runtime`, `Module`, `Instance`, etc.).
// Keeping them opaque means downstream compiles without WAMR.

pub struct WamrRuntime {
    // Fields elided in the skeleton. Real:
    //   inner: wamr_rust_sdk::runtime::Runtime,
    _private: (),
}

pub struct WamrModule {
    _private: (),
}

pub struct WamrInstance {
    _private: (),
}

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

/// See `wit/host-wamr/runtime.wit`. A real implementation calls
/// `wamr_rust_sdk::runtime::Runtime::builder()` with fields mapped
/// from `RuntimeConfig`.
pub fn runtime_new(_exec_mode: ExecMode, _heap: Option<u32>, _stack: Option<u32>) -> WamrRuntime {
    todo!("WAMR: Runtime::builder().{{exec_mode, heap, stack}}.build()");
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
///
/// Real body: `wamr_rust_sdk::module::Module::from_buf(&rt, &bytes,
/// name)`. Returns a wasmtime-side handle that owns the SDK's Module.
pub fn module_from_bytes(
    _runtime: &WamrRuntime,
    _bytes: &[u8],
    _name: Option<&str>,
) -> Result<WamrModule, WamrError> {
    todo!("WAMR: Module::from_buf(&rt, bytes, name)");
}

/// Enumerate export names for `find-export` lookups and diagnostics.
///
/// Real body: WAMR SDK doesn't expose a direct export-listing call;
/// walk `wasm_module_get_export_desc` for each `export_i` up to
/// `wasm_module_get_export_count`.
pub fn module_export_names(_module: &WamrModule) -> Vec<String> {
    todo!("WAMR: walk wasm_module_get_export_desc");
}

/// Enumerate import names in `module::name` form.
///
/// Real body: walk `wasm_module_get_import_desc` similarly.
pub fn module_import_names(_module: &WamrModule) -> Vec<String> {
    todo!("WAMR: walk wasm_module_get_import_desc");
}

// -----------------------------------------------------------------------------
// instance.wit — instantiate + call
// -----------------------------------------------------------------------------

/// Instantiate a module. Imports MUST already be registered via
/// `native_symbol_register` before this call.
///
/// Real body: `wamr_rust_sdk::instance::Instance::new(&rt, &module,
/// stack_size_or_default)`.
pub fn instance_new(
    _runtime: &WamrRuntime,
    _module: &WamrModule,
    _stack_size: Option<u32>,
) -> Result<WamrInstance, WamrError> {
    todo!("WAMR: Instance::new(&rt, &module, stack_size)");
}

/// Look up an exported function by name.
///
/// Real body: `Instance::find_export_func(name)` — returns `None`
/// for a missing name or for exports that aren't functions.
pub fn instance_find_export(
    _instance: &WamrInstance,
    _name: &str,
) -> Option<WamrFunction> {
    todo!("WAMR: Instance::find_export_func(name)");
}

/// Invoke a resolved function. Argument types are checked against
/// the wasm signature; a mismatch traps.
///
/// Real body: build `wamr_rust_sdk::value::WasmValues` from `args`,
/// call `Function::call(&instance, &values)`, unmarshal the result.
pub fn function_call(
    _function: &WamrFunction,
    _instance: &WamrInstance,
    _args: &[WamrValue],
) -> Result<Vec<WamrValue>, WamrError> {
    todo!("WAMR: Function::call(&instance, WasmValues::from(args))");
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
/// Real body: `wamr_rust_sdk::sys::wasm_runtime_register_natives(...)`
/// with a translated signature string ("(ii)i" for `(i32, i32) ->
/// i32`, etc.).
pub fn native_symbol_register(
    _runtime: &WamrRuntime,
    _module_name: &str,
    _function_name: &str,
    _signature: NativeSignature,
    _callback: CallbackId,
) -> Result<(), WamrError> {
    todo!("WAMR: wasm_runtime_register_natives(module, function, sig, cb)");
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
///
/// Real body: build `WasiContextBuilder`, populate args/env/preopens,
/// call `wasm_runtime_set_wasi_args_ex(module_inst, ...)`.
pub fn wasi_attach(
    _instance: &WamrInstance,
    _ctx: WasiCtx,
) -> Result<(), WamrError> {
    todo!("WAMR: wasm_runtime_set_wasi_args_ex(module_inst, ...)");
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
