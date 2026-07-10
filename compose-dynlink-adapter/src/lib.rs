//! WASM adapter — implements `compose:dynlink/linker` on top of the
//! portable `tegmentum:runtime/run` (one-shot exec) frontend + the
//! `host:bootstrap` artifact surface.
//!
//! See wit/world.wit for the composition topology.
//!
//! ## Scope (MVP shape-proof)
//!
//! Enough surface to demonstrate that the portable `tegmentum:runtime`
//! frontend can host the WCO `compose:dynlink/linker` contract. NOT
//! enough surface to gate anything in production:
//!
//! - No trust / signature verification.
//! - No registry lookup for `resolve-by-id`. MVP treats an id as a
//!   `host:bootstrap` artifact name.
//! - No trust-store or policy check on the resolved component.
//! - No memory / fuel limits.
//!
//! ## Why `tegmentum:runtime/run` instead of `.../control`
//!
//! The portable frontend has two invocation surfaces:
//!
//! * `control` — long-lived runtime + component + instance resources,
//!   with `Instance::invoke(export-name, args) -> list<value>`. The
//!   naturally-shaped path for `compose:dynlink/linker.invoke`.
//! * `run` — one-shot compile + instantiate + invoke-standard-entry.
//!   Everything happens in one host call; no resources persist.
//!
//! `control` is what we'd LIKE to use — it forwards `method` and
//! `payload` through to the provider's `handle` export. But the
//! `adapter-wasmtime` implementation of `control.Instance` has a
//! latent store-mismatch: `from_component` instantiates against the
//! caller's Runtime store, then stashes a FRESH Runtime for later
//! `invoke` calls, which then hit wasmtime's "object used with the
//! wrong store" assertion. The compose-dynlink demo is the first
//! caller to exercise both `from_component` and `invoke` on the same
//! instance handle, so it's the first to hit the bug.
//!
//! Rather than modify `adapter-wasmtime` (out of scope), this MVP
//! pivots to `run.exec`, which is the well-trodden path
//! (`guest-demo-portable-run` uses it). Trade-off: `run.exec` looks
//! up the standard entry points (`"run"`, `wasi:cli/run@0.2.x#run`)
//! and takes no arguments — so `method` and `payload` bytes cannot
//! reach the provider. The provider's `run` export must return a
//! canned `Value::VBytes(...)` response.
//!
//! This is a WEAKER proof than the ideal — it demonstrates the
//! full composition chain works end-to-end, but it does not yet
//! prove the byte-in/byte-out RPC forwarding. Fixing the
//! `adapter-wasmtime` store-mismatch would let this adapter switch
//! back to `control.Instance.invoke("handle", [VString(method),
//! VBytes(payload)])` and complete the proof; that's post-MVP work.

#[allow(warnings)]
mod bindings;

use bindings::exports::compose::dynlink::linker as export_linker;
use bindings::exports::compose::dynlink::linker::{Guest as LinkerGuest, GuestInstance};
use bindings::host::bootstrap::bootstrap as host_bootstrap;
use bindings::sys::compose::types::{Digest, Error, ErrorCode};
use bindings::tegmentum::runtime::run as rt_run;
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

/// A resolved provider component. Because we use `run.exec`
/// (one-shot semantics), we don't hold a live runtime/component/
/// instance — just the raw component bytes. Every `invoke` call
/// re-compiles + re-instantiates via `run.exec`. Wasteful, but
/// avoids the store-mismatch bug in `adapter-wasmtime`'s
/// `control.Instance` path.
pub struct DynlinkInstance {
    bytes: Vec<u8>,
}

impl GuestInstance for DynlinkInstance {
    fn invoke(
        &self,
        _method: String,
        _payload: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        // MVP: `run.exec` takes no arguments — method and payload are
        // dropped. Provider's `run` export must self-produce whatever
        // bytes it wants to return. See module-level doc.
        let value = rt_run::exec(&self.bytes, &[])
            .map_err(|e| map_tegmentum_err("run.exec on provider", e))?;

        match value {
            rt_types::Value::VBytes(bs) => Ok(bs),
            other => Err(compose_err(
                ErrorCode::InvalidInput,
                format!(
                    "provider `run` returned non-bytes value: {}",
                    describe_value(&other),
                ),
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
        // Registry lookup is deferred. Treat id as bootstrap name.
        resolve_by_bootstrap_name(&id)
    }
}

/// Shared body: name -> bytes via host:bootstrap. We just stash the
/// bytes; actual runtime work happens per-invoke.
fn resolve_by_bootstrap_name(name: &str) -> Result<export_linker::Instance, Error> {
    let bytes = host_bootstrap::get_artifact(name).map_err(|msg| {
        compose_err(
            ErrorCode::BlobNotFound,
            format!("bootstrap.get-artifact({name:?}): {msg}"),
        )
    })?;
    Ok(export_linker::Instance::new(DynlinkInstance { bytes }))
}

bindings::export!(Component with_types_in bindings);
