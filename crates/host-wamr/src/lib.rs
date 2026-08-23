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

// WAMR SDK FFI (wamr-sys) — the whole point of the crate. See
// workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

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
pub(crate) struct GlobalRuntime(pub(crate) wamr_rust_sdk::runtime::Runtime);
#[cfg(feature = "wamr")]
unsafe impl Sync for GlobalRuntime {}
#[cfg(feature = "wamr")]
unsafe impl Send for GlobalRuntime {}

#[cfg(feature = "wamr")]
pub(crate) static GLOBAL_RUNTIME: OnceLock<GlobalRuntime> = OnceLock::new();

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
pub(crate) fn ensure_thread_env() {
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
    pub(crate) inner: wamr_rust_sdk::module::Module,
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
    pub(crate) inner: wamr_rust_sdk::instance::Instance,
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
    pub(crate) inner: wamr_rust_sdk::function::Function,
    /// Raw pointer to the module instance this function was resolved
    /// from. Copied at find_export time so Function::call doesn't
    /// need to look up the instance separately — the WIT signature
    /// doesn't thread the instance through.
    ///
    /// Sound because WAMR module-instance pointers are stable for the
    /// lifetime of the instance, and the instance IS kept alive in
    /// the resource table until adapter-wamr's InstanceRes drops.
    pub(crate) inst_ptr: *mut core::ffi::c_void,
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
/// Matches the shape of `wasmos_runtime::internal::HostState` — a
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
// SDK-wrapping free-function surface
//
// Body lives in `sdk.rs`. Grouped there: the runtime lifecycle, module
// load / import / export walks, instance construction + function call,
// the WASI ctx attach, AoT format sniff, and the shared `WamrError`
// type + `map_err` bridge. All public items are re-exported at the
// crate root so downstream embedders keep addressing them as
// `host_wamr::…`; the bindgen'd `impl host::wamr::…` blocks below
// thin-wrap them.
// -----------------------------------------------------------------------------

mod sdk;

pub use sdk::{
    function_call, instance_find_export, instance_new, is_aot,
    module_export_names, module_from_bytes, module_import_names, module_set_wasi_ctx,
    runtime_new, wasi_attach, ExecMode, WamrError, WamrValue, WasiCtx,
};
#[cfg(feature = "wamr")]
pub(crate) use sdk::map_err;

// -----------------------------------------------------------------------------
// native-symbols.wit — register host functions
//
// Body lives in `natives.rs`. The public free functions and portable types
// are re-exported at the crate root below so downstream embedders and the
// bindgen'd Host trait impls keep addressing them as `host_wamr::…` /
// `crate::…`. The two internal sub-modules (`deferred_natives`,
// `dispatch`) surface as `pub(crate)` for the state-machine tests and for
// the drain calls in `module_from_bytes` / `instance_new`.
// -----------------------------------------------------------------------------

mod natives;

pub use natives::{
    dispatch_install, dispatch_remove, native_symbol_register,
    native_symbol_register_with_dispatch, parse_signature_string, CallbackId,
    NativeSignature, ValType,
};
pub(crate) use natives::deferred_natives;
#[cfg(test)]
pub(crate) use natives::dispatch;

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
        #[cfg(not(feature = "wamr"))]
        {
            let _ = (inst_rep, self_, &mapped_args);
            todo!("skeleton")
        }
        #[cfg(feature = "wamr")]
        {
            let rets = {
                let inst_ref: &WamrInstance = self
                    .table
                    .get(&Resource::<WamrInstance>::new_borrow(inst_rep))
                    .expect("last instance lookup");
                let func_ref: &WamrFunction = self.table.get(&self_).map_err(err)?;
                function_call(func_ref, inst_ref, &mapped_args).map_err(portable_err)?
            };
            // Map back to the WIT-side `types.value` shape — primitives
            // only (the WIT surface predates the extended
            // `Bytes`/`String` WamrValue variants; those are dispatch-
            // callback shapes, not wasm return values). `function_call`
            // above decodes wasm returns from
            // `wasm_func_get_result_types`, which only yields the four
            // wasm 1.0 valkinds — so Bytes/String here would indicate an
            // internal bug. Surface it as an error rather than panic.
            let mut mapped: Vec<host::wamr::types::Value> =
                Vec::with_capacity(rets.len());
            for v in rets {
                let m = match v {
                    WamrValue::I32(x) => host::wamr::types::Value::VI32(x),
                    WamrValue::I64(x) => host::wamr::types::Value::VI64(x),
                    WamrValue::F32(x) => host::wamr::types::Value::VF32(x),
                    WamrValue::F64(x) => host::wamr::types::Value::VF64(x),
                    other @ (WamrValue::Bytes(_) | WamrValue::String(_)) => {
                        return Err(host::wamr::types::Error {
                            message: format!(
                                "HostFunction::call: unexpected {other:?} in wasm \
                                 return values (WIT surface carries primitives only)"
                            ),
                            code: None,
                        });
                    }
                };
                mapped.push(m);
            }
            Ok(mapped)
        }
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
/// Companion to `wasmos_runtime::internal::add_to_linker` — call from a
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

#[cfg(test)]
mod tests;
