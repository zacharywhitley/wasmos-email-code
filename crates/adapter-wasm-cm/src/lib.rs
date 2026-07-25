//! Portable adapter — thin translation layer between the portable
//! `wasmos:runtime/component-model` frontend and the CM-level host
//! contract `wasmcm:host/component-runtime`.
//!
//! # Composition
//!
//! adapter-wasm-cm imports `wasmcm:host/component-runtime` (which any
//! wasmcm-cm-host-* implementation satisfies) and re-exports
//! `wasmos:runtime/component-model`. The host owns runtime-guest
//! driving via its layer-1 raw imports; this adapter is bindings-only
//! translation.
//!
//! # How it works
//!
//! `Component::from_bytes` → `component-runtime.compile(bytes)`.
//! `Instance::from_component` → `component-runtime.instantiate(borrow, caps)`.
//! `Instance::invoke` → `component-runtime.invoke(borrow, name, args)`.
//!
//! Value + capability shapes are 1:1 across the two interfaces (both
//! are the shared 7-arm shape).

// -- provider-manifest custom-section carrier ---------------------------
// ADR 0001 (Decided #3): the resolver reads `wasmos-provider-manifest`
// bytes from whichever carrier the adapter ships them in. For a .wasm
// adapter that carrier is a custom section on the produced module.
// Rust's `#[link_section]` on the wasm32 target places `static` bytes
// verbatim into a Wasm custom section whose name is the section name
// (`wasmos-provider-manifest`); `#[used]` blocks dead-code elimination.
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth mirrored
// in Cargo.toml's `[package.metadata.wasmos-provider-manifest]` block.
#[used]
#[unsafe(link_section = "wasmos-provider-manifest")]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

#[allow(warnings)]
mod bindings;

// ADR-0003 §Streaming — Layer-2 impl for wasmos:runtime/http-streaming.
// #[cfg(any())]-gated (never compiles) — see the module docstring for
// why (cargo-component 0.21.1 pins wit-bindgen 0.41; the stream-return
// recipe needs 0.60). Kept in-tree so the design doesn't drift from
// the WIT and so the "turn it on" PR is one gate flip.
#[cfg(any())]
mod http_streaming_design;

use bindings::exports::wasmos::runtime::component_model::{
    self as export_component_model, Capability as PortableCapability, ComponentBorrow, Error,
    Guest as ComponentModelGuest, GuestComponent, GuestInstance, Value as PortableValue,
};
use bindings::exports::wasmos::runtime::http::{
    Guest as HttpGuest, Request as ExportedRequest, Response as ExportedResponse,
};
use bindings::exports::wasmos::runtime::info::{Guest as InfoGuest, RuntimeInfo};
use bindings::exports::wasmos::runtime::timers::Guest as TimersGuest;
use bindings::tegmentum::common::errors::ErrorCategory;
use bindings::wasmcm::host::component_runtime as cr;
use bindings::wasmcm::host::core_engine as ce;
use bindings::wasmos::host::http as host_http;
use bindings::wasmos::host::timers as host_timers;
use bindings::wasmos::runtime::core::Runtime as PortableRuntime;

pub(crate) fn err(category: ErrorCategory, message: impl Into<String>) -> Error {
    Error { category, message: message.into() }
}

// --------------------------------------------------------------------
// Value / Capability translation between portable and CM-host shapes.
// Same 7-arm shape, but wit-bindgen generates distinct Rust types per
// interface — so we translate directly.
// --------------------------------------------------------------------

fn portable_val_to_cr(v: PortableValue) -> cr::Value {
    match v {
        PortableValue::VI32(x) => cr::Value::VI32(x),
        PortableValue::VI64(x) => cr::Value::VI64(x),
        PortableValue::VF32(x) => cr::Value::VF32(x),
        PortableValue::VF64(x) => cr::Value::VF64(x),
        PortableValue::VString(s) => cr::Value::VString(s),
        PortableValue::VBytes(b) => cr::Value::VBytes(b),
        PortableValue::VNull => cr::Value::VNull,
    }
}

fn cr_val_to_portable(v: cr::Value) -> PortableValue {
    match v {
        cr::Value::VI32(x) => PortableValue::VI32(x),
        cr::Value::VI64(x) => PortableValue::VI64(x),
        cr::Value::VF32(x) => PortableValue::VF32(x),
        cr::Value::VF64(x) => PortableValue::VF64(x),
        cr::Value::VString(s) => PortableValue::VString(s),
        cr::Value::VBytes(b) => PortableValue::VBytes(b),
        cr::Value::VNull => PortableValue::VNull,
    }
}

fn portable_cap_to_cr(c: PortableCapability) -> cr::Capability {
    cr::Capability { name: c.name, scope: c.scope }
}

// --------------------------------------------------------------------
// core-engine.error / cr.error carry the same shape but wit-bindgen
// generates distinct types. Both consume the tegmentum:common error
// vocabulary indirectly; map arm-by-arm to a portable Error carrying an
// ErrorCategory + message.
// --------------------------------------------------------------------

fn ce_error_to_portable(e: ce::Error) -> Error {
    match e {
        ce::Error::Malformed(m) => err(ErrorCategory::InvalidArgument, format!("malformed: {m}")),
        ce::Error::Invalid(m) => err(ErrorCategory::InvalidArgument, format!("invalid: {m}")),
        ce::Error::Unlinkable(m) => err(ErrorCategory::InvalidArgument, format!("unlinkable: {m}")),
        ce::Error::Uninstantiable(m) => err(ErrorCategory::InvalidArgument, format!("uninstantiable: {m}")),
        ce::Error::Compile(m) => err(ErrorCategory::InvalidArgument, format!("compile: {m}")),
        ce::Error::Trap(_) => err(ErrorCategory::Internal, "trap".to_string()),
        ce::Error::UnsupportedFeature(m) => err(ErrorCategory::Unsupported, format!("unsupported-feature: {m}")),
        ce::Error::InvalidHandle => err(ErrorCategory::NotFound, "invalid-handle".to_string()),
        ce::Error::Io(m) => err(ErrorCategory::Io, format!("io: {m}")),
    }
}

// --------------------------------------------------------------------
// Component resource — wraps a component handle from the host.
// --------------------------------------------------------------------

pub struct ComponentRes {
    inner: cr::Component,
}

impl GuestComponent for ComponentRes {
    fn from_bytes(_rt: &PortableRuntime, bytes: Vec<u8>) -> Result<export_component_model::Component, Error> {
        let c = cr::compile(&bytes).map_err(ce_error_to_portable)?;
        Ok(export_component_model::Component::new(ComponentRes { inner: c }))
    }

    fn export_names(&self) -> Vec<String> {
        cr::component_export_names(&self.inner)
    }
}

// --------------------------------------------------------------------
// Instance resource — wraps an instance handle from the host.
// --------------------------------------------------------------------

pub struct InstanceRes {
    inner: cr::Instance,
}

impl GuestInstance for InstanceRes {
    fn from_component(
        _rt: &PortableRuntime,
        component: ComponentBorrow<'_>,
        caps: Vec<PortableCapability>,
    ) -> Result<export_component_model::Instance, Error> {
        let cr_caps: Vec<cr::Capability> = caps.into_iter().map(portable_cap_to_cr).collect();
        let component: &ComponentRes = component.get();
        let i = cr::instantiate(&component.inner, &cr_caps).map_err(ce_error_to_portable)?;
        Ok(export_component_model::Instance::new(InstanceRes { inner: i }))
    }

    fn invoke(&self, export_name: String, args: Vec<PortableValue>) -> Result<Vec<PortableValue>, Error> {
        let cr_args: Vec<cr::Value> = args.into_iter().map(portable_val_to_cr).collect();
        let results = cr::invoke(&self.inner, &export_name, &cr_args).map_err(ce_error_to_portable)?;
        Ok(results.into_iter().map(cr_val_to_portable).collect())
    }
}

// --------------------------------------------------------------------
// Top-level Guest
// --------------------------------------------------------------------

struct Adapter;

impl ComponentModelGuest for Adapter {
    type Component = ComponentRes;
    type Instance = InstanceRes;
}

const FEATURES: &[&str] = &[
    "component-model",
];

impl InfoGuest for Adapter {
    fn get_info() -> RuntimeInfo {
        RuntimeInfo {
            name: "wasm-cm".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            features: FEATURES.iter().map(|s| (*s).into()).collect(),
        }
    }

    fn supports(feature: String) -> bool {
        FEATURES.contains(&feature.as_str())
    }
}

// --------------------------------------------------------------------
// ADR-0004 Layer 2 — capability semantics live in adapter-wasm-cm.wasm.
// Both `TimersGuest` and `HttpGuest` are the ONE wasm impl per capability
// that every backend uses; they call through the uniform Layer-1
// `wasmos:host/*` primitives that every wasm-cm host provides.
// --------------------------------------------------------------------

/// Default end-to-end HTTP timeout when the caller passes 0. Matches
/// the ADR-0003 §MVP ceiling.
const DEFAULT_HTTP_TIMEOUT_NANOS: u64 = 30_000_000_000;

/// Body-size ceiling for both request and response in the buffered
/// MVP. Streaming lifts this in the follow-up capability sibling
/// (ADR-0003 §Streaming).
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

// wasmos:runtime/timers — thin translation into wasmos:host/timers.
// The Error type on both sides is the same underlying
// `tegmentum:common/errors::error` record (wit-bindgen aliases both
// import-site and export-site `Error`s back to that single Rust type),
// so no arm-mapping is needed.
impl TimersGuest for Adapter {
    fn wait_for_nanos(nanos: u64) -> Result<(), Error> {
        host_timers::wait_for_nanos(nanos)
    }
    fn wait_until_nanos(deadline_monotonic_ns: u64) -> Result<(), Error> {
        host_timers::wait_until_nanos(deadline_monotonic_ns)
    }
}

// wasmos:runtime/http — bindings-only translation over
// wasmos:host/http::fetch. Bodies are buffered on both sides
// (list<u8> at the WIT layer, not stream — the MVP is buffered per
// ADR-0003 §Streaming). Enforces the 16 MiB body cap and substitutes
// the 30s default timeout when the caller passes 0.
impl HttpGuest for Adapter {
    fn fetch(req: ExportedRequest) -> Result<ExportedResponse, Error> {
        if req.body.len() > MAX_BODY_BYTES {
            return Err(err(
                ErrorCategory::InvalidArgument,
                format!(
                    "request body exceeds {} MiB cap (was {} bytes)",
                    MAX_BODY_BYTES / (1024 * 1024),
                    req.body.len()
                ),
            ));
        }

        let timeout_ns = if req.timeout_ns == 0 {
            DEFAULT_HTTP_TIMEOUT_NANOS
        } else {
            req.timeout_ns
        };

        let host_req = host_http::Request {
            method: req.method,
            url: req.url,
            headers: req.headers,
            body: req.body,
            timeout_ns,
        };

        let host_resp = host_http::fetch(&host_req)?;

        if host_resp.body.len() > MAX_BODY_BYTES {
            return Err(err(
                ErrorCategory::ResourceExhausted,
                format!(
                    "response body exceeds {} MiB cap (was {} bytes)",
                    MAX_BODY_BYTES / (1024 * 1024),
                    host_resp.body.len()
                ),
            ));
        }

        Ok(ExportedResponse {
            status: host_resp.status,
            headers: host_resp.headers,
            body: host_resp.body,
        })
    }
}

bindings::export!(Adapter with_types_in bindings);
