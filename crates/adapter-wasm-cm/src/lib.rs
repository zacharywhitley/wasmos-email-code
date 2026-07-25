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

use bindings::exports::wasmos::runtime::component_model::{
    self as export_component_model, Capability as PortableCapability, ComponentBorrow, Error,
    Guest as ComponentModelGuest, GuestComponent, GuestInstance, Value as PortableValue,
};
use bindings::exports::wasmos::runtime::info::{Guest as InfoGuest, RuntimeInfo};
use bindings::exports::wasmos::runtime::timers::Guest as TimersGuest;
use bindings::tegmentum::common::errors::ErrorCategory;
use bindings::wasmcm::host::component_runtime as cr;
use bindings::wasmcm::host::core_engine as ce;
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

// wasmos:runtime/timers stub. adapter-wasm-cm has no time source of its own —
// it delegates through wasmcm:host/component-runtime, which doesn't expose
// sleep. If a caller needs timing, compose adapter-wasm-cm with an adapter
// that provides real timers.
impl TimersGuest for Adapter {
    fn wait_for_nanos(_nanos: u64) -> Result<(), Error> {
        Err(err(ErrorCategory::Unsupported, "wasmos:runtime/timers: adapter-wasm-cm has no time source; compose with an adapter that provides timers"))
    }
    fn wait_until_nanos(_deadline_monotonic_ns: u64) -> Result<(), Error> {
        Err(err(ErrorCategory::Unsupported, "wasmos:runtime/timers: adapter-wasm-cm has no time source; compose with an adapter that provides timers"))
    }
}

bindings::export!(Adapter with_types_in bindings);
