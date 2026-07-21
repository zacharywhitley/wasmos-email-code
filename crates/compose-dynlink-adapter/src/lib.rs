//! WASM adapter — implements `compose:dynlink/linker` on top of
//! `tegmentum:runtime/control` (rich management with long-lived
//! resources) + the `host:bootstrap` artifact surface.
//!
//! See wit/world.wit for the composition topology.
//!
//! ## Scope (MVP)
//!
//! Enough surface to demonstrate that the portable `tegmentum:runtime`
//! frontend can host the WCO `compose:dynlink/linker` contract with
//! full byte-forwarding round-trip. NOT enough surface to gate anything
//! in production:
//!
//! - No trust / signature verification.
//! - No registry lookup for `resolve-by-id`. MVP treats an id as a
//!   `host:bootstrap` artifact name.
//! - No trust-store or policy check on the resolved component.
//! - No memory / fuel limits.
//!
//! ## Byte-forwarding pattern
//!
//! `compose:dynlink/linker.invoke(method, payload)` translates to
//! `tegmentum:runtime/control.Instance::invoke("handle",
//! [VString(method), VBytes(payload)])`. The provider's `handle` export
//! receives the two values, does its work, and returns bytes; the
//! adapter extracts the bytes and hands them back to the linker
//! caller. Full round-trip, no canned responses.
//!
//! The provider is expected to export a top-level `handle: func(method:
//! string, payload: list<u8>) -> list<u8>` (or `-> result<list<u8>,
//! ...>` — this adapter accepts either the direct list return or a
//! v-null-on-error convention).
//!
//! The adapter uses `resource-limits::default()` for the runtime it
//! creates per resolution. A production version would take limits from
//! the caller's request or a policy source.

#[allow(warnings)]
mod bindings;

use bindings::exports::compose::dynlink::linker as export_linker;
use bindings::exports::compose::dynlink::linker::{Guest as LinkerGuest, GuestInstance};
use bindings::host::bootstrap::bootstrap as host_bootstrap;
use bindings::sys::compose::types::{Digest, Error, ErrorCode};
use bindings::tegmentum::runtime::control as rt_control;
use bindings::tegmentum::runtime::types as rt_types;

// -----------------------------------------------------------------------------
// Error helpers
// -----------------------------------------------------------------------------

fn compose_err(code: ErrorCode, message: impl Into<String>) -> Error {
    Error {
        code,
        message: message.into(),
        context: None,
    }
}

fn map_tegmentum_err(kind_desc: &str, e: rt_types::Error) -> Error {
    let code = match e.kind {
        rt_types::ErrorKind::NotFound => ErrorCode::ExecMissingExport,
        rt_types::ErrorKind::AlreadyExists => ErrorCode::InternalError,
        rt_types::ErrorKind::PermissionDenied => ErrorCode::ExecCapabilityDenied,
        rt_types::ErrorKind::ResourceExhausted => ErrorCode::ExecResourceExhausted,
        rt_types::ErrorKind::InvalidArgument => ErrorCode::InvalidInput,
        rt_types::ErrorKind::Internal => ErrorCode::InternalError,
    };
    compose_err(code, format!("{kind_desc}: {}", e.message))
}

/// Format a `digest` as a bootstrap artifact name. In real
/// deployments the digest is a content hash and mapping it to a
/// blob store lookup is a trust-verified operation. MVP treats the
/// digest bytes as UTF-8 if they parse, else hex-encodes them.
fn digest_to_bootstrap_name(d: &Digest) -> String {
    if let Ok(s) = std::str::from_utf8(d) {
        return s.to_string();
    }
    let mut hex = String::with_capacity(d.len() * 2);
    for b in d {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

// -----------------------------------------------------------------------------
// Instance resource
// -----------------------------------------------------------------------------

/// A resolved provider component with a live tegmentum:runtime
/// instance backing it. Constructed by resolve-by-{digest,id}; the
/// runtime + component + instance live for the resource's lifetime.
pub struct DynlinkInstance {
    // Order matters for drop: instance depends on component depends on
    // runtime. Store the deepest handle at the top so it drops last.
    #[allow(dead_code)]
    runtime: rt_control::Runtime,
    #[allow(dead_code)]
    component: rt_control::Component,
    instance: rt_control::Instance,
}

impl GuestInstance for DynlinkInstance {
    fn invoke(
        &self,
        method: String,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        // Full byte-forwarding: invoke the provider's `handle` export
        // with the method + payload the linker caller sent us.
        let args = vec![
            rt_types::Value::VString(method),
            rt_types::Value::VBytes(payload),
        ];
        let results = self
            .instance
            .invoke("handle", &args)
            .map_err(|e| map_tegmentum_err("provider.handle", e))?;

        // Extract the single bytes result. Provider convention: return
        // a v-bytes value directly.
        match results.into_iter().next() {
            Some(rt_types::Value::VBytes(bs)) => Ok(bs),
            Some(other) => Err(compose_err(
                ErrorCode::InvalidInput,
                format!(
                    "provider `handle` returned non-bytes value: {}",
                    describe_value(&other),
                ),
            )),
            None => Err(compose_err(
                ErrorCode::InvalidInput,
                "provider `handle` returned no values",
            )),
        }
    }
}

fn describe_value(v: &rt_types::Value) -> &'static str {
    match v {
        rt_types::Value::VI32(_) => "v-i32",
        rt_types::Value::VI64(_) => "v-i64",
        rt_types::Value::VF32(_) => "v-f32",
        rt_types::Value::VF64(_) => "v-f64",
        rt_types::Value::VString(_) => "v-string",
        rt_types::Value::VBytes(_) => "v-bytes",
        rt_types::Value::VNull => "v-null",
    }
}

// -----------------------------------------------------------------------------
// Top-level Guest — resolve-by-digest / resolve-by-id
// -----------------------------------------------------------------------------

struct Component;

impl LinkerGuest for Component {
    type Instance = DynlinkInstance;

    fn resolve_by_digest(d: Digest) -> Result<export_linker::Instance, Error> {
        let name = digest_to_bootstrap_name(&d);
        resolve_by_bootstrap_name(&name)
    }

    fn resolve_by_id(id: String) -> Result<export_linker::Instance, Error> {
        // Registry lookup deferred — treat id as bootstrap artifact name.
        resolve_by_bootstrap_name(&id)
    }
}

/// Shared body: bootstrap.get-artifact → compile → instantiate →
/// stash all three handles on the DynlinkInstance resource. All the
/// tegmentum resources live until the compose-dynlink instance is
/// dropped.
fn resolve_by_bootstrap_name(name: &str) -> Result<export_linker::Instance, Error> {
    let bytes = host_bootstrap::get_artifact(name).map_err(|msg| {
        compose_err(
            ErrorCode::BlobNotFound,
            format!("bootstrap.get-artifact({name:?}): {msg}"),
        )
    })?;

    let runtime = rt_control::Runtime::new(rt_types::ResourceLimits {
        max_memory_bytes: None,
        cycle_budget: None,
    });
    let component = rt_control::Component::from_bytes(&runtime, &bytes)
        .map_err(|e| map_tegmentum_err("Component::from_bytes", e))?;
    // MVP: no cap translation. Real deployments would translate the
    // compose-dynlink caller's grants into tegmentum caps here.
    let instance = rt_control::Instance::from_component(&runtime, &component, &[])
        .map_err(|e| map_tegmentum_err("Instance::from_component", e))?;

    Ok(export_linker::Instance::new(DynlinkInstance {
        runtime,
        component,
        instance,
    }))
}

bindings::export!(Component with_types_in bindings);
