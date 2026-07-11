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

bindings::export!(Component with_types_in bindings);
