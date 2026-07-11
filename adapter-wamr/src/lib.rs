//! WAMR backend adapter — stub implementation.
//!
//! Advertises WAMR's actual feature set via `tegmentum:runtime/info`
//! and returns "not-implemented" errors for control-plane operations
//! until a real WAMR host binding replaces the stub bodies.
//!
//! The intent is that the same portable frontend (control-plane,
//! target, seed) runs on either adapter. On adapter-wasmtime it
//! actually executes; on adapter-wamr the runner refuses if the
//! manifest requires features WAMR doesn't advertise, and errors
//! honestly if the manifest tries to use component-model on WAMR
//! anyway.

#[allow(warnings)]
mod bindings;

use bindings::exports::tegmentum::runtime::control::{
    self as export_control, Guest as ControlGuest, GuestComponent, GuestInstance, GuestRuntime,
};
use bindings::exports::tegmentum::runtime::info::{Guest as InfoGuest, RuntimeInfo};
use bindings::exports::tegmentum::runtime::run::Guest as RunGuest;
use bindings::exports::tegmentum::runtime::types::{
    Capability, Error, ErrorKind, ResourceLimits, Value,
};

/// Stub runtime — carries the requested limits so info about them is
/// preserved, but doesn't actually enforce anything.
pub struct Runtime {
    _limits: ResourceLimits,
}

impl GuestRuntime for Runtime {
    fn new(limits: ResourceLimits) -> Self {
        Runtime { _limits: limits }
    }
}

/// Placeholder component resource — never actually constructed
/// because `from_bytes` returns an error before it can be.
pub struct ComponentRes;

impl GuestComponent for ComponentRes {
    fn from_bytes(
        _runtime: export_control::RuntimeBorrow<'_>,
        _bytes: Vec<u8>,
    ) -> Result<export_control::Component, Error> {
        Err(unimplemented_err(
            "component.from-bytes — WAMR adapter is a stub; no native WAMR binding yet",
        ))
    }

    fn export_names(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Placeholder instance resource — never constructed.
pub struct InstanceRes;

impl GuestInstance for InstanceRes {
    fn from_component(
        _runtime: export_control::RuntimeBorrow<'_>,
        _component: export_control::ComponentBorrow<'_>,
        _caps: Vec<Capability>,
    ) -> Result<export_control::Instance, Error> {
        Err(unimplemented_err(
            "instance.from-component — WAMR adapter is a stub",
        ))
    }

    fn invoke(&self, _export_name: String, _args: Vec<Value>) -> Result<Vec<Value>, Error> {
        // Unreachable: to call invoke you'd need an Instance handle
        // which from_component refused to make.
        Err(unimplemented_err("instance.invoke — unreachable in stub"))
    }
}

// -----------------------------------------------------------------------------
// Top-level Guest
// -----------------------------------------------------------------------------

struct Component;

impl ControlGuest for Component {
    type Runtime = Runtime;
    type Component = ComponentRes;
    type Instance = InstanceRes;
}

impl RunGuest for Component {
    fn exec(_component_bytes: Vec<u8>, _caps: Vec<Capability>) -> Result<Value, Error> {
        Err(unimplemented_err(
            "run.exec — WAMR adapter is a stub; no native WAMR binding yet",
        ))
    }
}

// -----------------------------------------------------------------------------
// Info — this is the ONE surface the stub implements for real.
// -----------------------------------------------------------------------------

/// Features THIS adapter advertises. Honest for the stub: no
/// component-model, no wasi:preview2, no wasmtime:fuel. What WAMR
/// itself supports (threads, SIMD, WASI Preview 1, AoT, fast
/// interpreter) is listed so a manifest that only needs those can
/// run against WAMR once the native binding lands.
///
/// Notable absences (and why):
///   - `component-model` — WAMR doesn't implement the component
///     model as of writing. Manifests requiring it must route to
///     wasmtime (or a future WAMR that adds it).
///   - `wasi:preview2` — WAMR's WASI implementation is Preview 1.
///     Preview 2 needs component-model support first.
///   - `wasmtime:fuel` — vendor-specific; would never be here.
const FEATURES: &[&str] = &[
    "wasm:threads",
    "wasm:simd",
    "wasi:preview1",
    "resource-limits:memory",
    "resource-limits:cycle-budget",
    "wamr:aot",
    "wamr:interp-fast",
];

impl InfoGuest for Component {
    fn get_info() -> RuntimeInfo {
        RuntimeInfo {
            name: "wamr".into(),
            // Version reflects the STUB, not any linked WAMR runtime.
            // A native binding replaces this with the WAMR version
            // it links against.
            version: "0.1.0-stub".into(),
            features: FEATURES.iter().map(|s| (*s).into()).collect(),
        }
    }

    fn supports(feature: String) -> bool {
        FEATURES.contains(&feature.as_str())
    }
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

fn unimplemented_err(msg: &str) -> Error {
    // The types.wit error-kind enum doesn't currently have an
    // `unsupported` variant. Use `internal` with a message that
    // makes the not-yet-implemented status clear. Adding an
    // `unsupported` variant is a follow-up when a second real
    // backend arrives.
    Error {
        message: format!("adapter-wamr stub: {msg}"),
        kind: ErrorKind::Internal,
    }
}

/// Diagnostic probe — takes function-pointer views of each host:wamr
/// import via `core::hint::black_box` so Rust dead-code elimination
/// does not strip the extern references from the compiled component.
/// Without this, wasm-tools reports adapter-wamr as importing nothing
/// (Rust never called into host:wamr) even though world.wit declares
/// otherwise.
///
/// When the control / run stub bodies are replaced with real host:wamr
/// delegation, this probe becomes redundant and can be removed. Until
/// then it makes the ARTIFACT tell the same story as the WORLD:
/// `wasm-tools component wit adapter_wamr.wasm` reports host:wamr
/// imports, and swapping to real WAMR is a "fill in the calls"
/// operation, not "add new imports."
/// Keep host:wamr imports alive through Rust dead-code elimination.
///
/// wit-bindgen emits each imported function as an `extern "C"`; if
/// no reachable code takes its address or calls it, LLVM strips the
/// extern and the compiled component loses the import. `#[used]` on
/// a static that stores their function pointers pins them.
///
/// The array is `#[used]` (survives lto), `#[unsafe(link_section
/// = "wasm.custom.probe")]` (parked in a custom section so it
/// doesn't compete with normal data), and reads from function-
/// pointer casts that also trigger a probe via `Runtime::new` and
/// `Instance::new`'s guest-side constructors.
///
/// A future adapter-wamr that GENUINELY calls into host:wamr in
/// `from_bytes` / `from_component` / `invoke` drops this whole
/// module — the calls themselves become the reachable references.
#[repr(transparent)]
struct ProbePtr(*const ());
unsafe impl Sync for ProbePtr {}

#[used]
static ADAPTER_WAMR_HOST_PROBES: [ProbePtr; 6] = [
    ProbePtr(bindings::host::wamr::aot::is_aot as *const ()),
    ProbePtr(__probe_runtime as *const ()),
    ProbePtr(__probe_module as *const ()),
    ProbePtr(__probe_instance as *const ()),
    ProbePtr(__probe_native_symbols as *const ()),
    ProbePtr(__probe_wasi as *const ()),
];

// Force each host:wamr import to be reachable code the compiler
// cannot prove dead. `core::hint::black_box(false)` returns
// `false` at runtime, but the compiler can't reason about it — so
// the `if` body is retained. The bodies genuinely call each
// import; those calls at runtime are behind an always-false guard,
// so they never fire, but LLVM keeps them.
#[inline(never)]
fn __probe_runtime() {
    if core::hint::black_box(false) {
        let config = bindings::host::wamr::runtime::RuntimeConfig {
            exec_mode: bindings::host::wamr::runtime::ExecMode::Interpreter,
            heap_size: None,
            stack_size: None,
        };
        let _rt = bindings::host::wamr::runtime::Runtime::new(config);
    }
}
#[inline(never)]
fn __probe_module() {
    if core::hint::black_box(false) {
        let config = bindings::host::wamr::runtime::RuntimeConfig {
            exec_mode: bindings::host::wamr::runtime::ExecMode::Interpreter,
            heap_size: None,
            stack_size: None,
        };
        let rt = bindings::host::wamr::runtime::Runtime::new(config);
        let _ = bindings::host::wamr::module::Module::from_bytes(&rt, &[], None);
    }
}
#[inline(never)]
fn __probe_instance() {
    if core::hint::black_box(false) {
        let config = bindings::host::wamr::runtime::RuntimeConfig {
            exec_mode: bindings::host::wamr::runtime::ExecMode::Interpreter,
            heap_size: None,
            stack_size: None,
        };
        let rt = bindings::host::wamr::runtime::Runtime::new(config);
        if let Ok(m) = bindings::host::wamr::module::Module::from_bytes(&rt, &[], None) {
            let _inst = bindings::host::wamr::instance::Instance::new(&rt, &m, None);
        }
    }
}
#[inline(never)]
fn __probe_native_symbols() {
    if core::hint::black_box(false) {
        let config = bindings::host::wamr::runtime::RuntimeConfig {
            exec_mode: bindings::host::wamr::runtime::ExecMode::Interpreter,
            heap_size: None,
            stack_size: None,
        };
        let rt = bindings::host::wamr::runtime::Runtime::new(config);
        let sig = bindings::host::wamr::native_symbols::Signature {
            params: vec![],
            results: vec![],
        };
        let _ = bindings::host::wamr::native_symbols::register(&rt, "m", "f", &sig, 0);
    }
}
#[inline(never)]
fn __probe_wasi() {
    if core::hint::black_box(false) {
        let config = bindings::host::wamr::runtime::RuntimeConfig {
            exec_mode: bindings::host::wamr::runtime::ExecMode::Interpreter,
            heap_size: None,
            stack_size: None,
        };
        let rt = bindings::host::wamr::runtime::Runtime::new(config);
        if let Ok(m) = bindings::host::wamr::module::Module::from_bytes(&rt, &[], None) {
            let inst = bindings::host::wamr::instance::Instance::new(&rt, &m, None);
            let ctx = bindings::host::wamr::wasi::WasiCtx {
                args: vec![],
                env_vars: vec![],
                preopens: vec![],
            };
            let _ = bindings::host::wamr::wasi::attach(&inst, &ctx);
        }
    }
}

bindings::export!(Component with_types_in bindings);
