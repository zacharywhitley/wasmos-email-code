//! ADR-0029 §Phase 6.8.b — CM host bindings expressed via wasmos-runtime-api's
//! `#[host_iface]` + `WitBridge` derives instead of
//! `wasmtime::component::bindgen!`.
//!
//! # Why this crate exists
//!
//! `hosts/rust-cm` today bakes `wasmtime::component::bindgen!` at the
//! CM-host boundary. That means the *host trait* a wasm-cm consumer
//! implements to satisfy `wasmcm:host/*` imports carries wasmtime types
//! (`ResourceTable`, `wasmtime::Result`, generated resource wrappers) in
//! its signature. Any consumer that wants to run wasm-cm components on
//! WAMR, on a browser JSPI adapter, or on a future wasmos-only edge
//! runtime pays for that bake-in even though the CM host code they
//! write is runtime-independent.
//!
//! This crate replaces the bindgen! site with runtime-independent
//! wasmos primitives:
//!
//! * `Value` + `Capability` from `wasmcm:host/types` become plain Rust
//!   types with `#[derive(WitVariant)]` / `#[derive(WitRecord)]`; they
//!   auto-marshal to/from `wasmos_runtime_api::Value` via `WitBridge`.
//! * Host traits (`ComponentRuntimeHost`, `CoreEngineHost`, etc.) are
//!   plain Rust traits whose async methods are lifted into a
//!   `wasmos_runtime_api::HostCall` implementation by the
//!   `#[host_iface]` attribute macro. No wasmtime types appear in
//!   the trait signature; no generated resource wrappers leak in.
//! * A caller wires the host implementation into any wasmos runtime by
//!   calling `add_component_runtime_to_wasmos_imports(&mut HostImports,
//!   host)`. Whatever runtime the caller selected (wasmtime v48, WAMR,
//!   browser) then hosts the CM interface with zero wasmtime-linker
//!   coupling on the host side.
//!
//! # Session 1 scope (this landing)
//!
//! Skeleton + `wasmcm:host/types` port + one demonstrator method on
//! `ComponentRuntimeHost` proving the shape end-to-end. Resource handle
//! semantics (`borrow<component>`, `borrow<instance>`) are stubbed to
//! opaque `u32` ids in this session; the full resource-marshaling
//! design lands in Session 2 alongside the remaining
//! `component-runtime` methods and the `core-engine` interface.
//!
//! See `docs/design/runtime-abstraction/phase-6-8-wasm-cm-recon.md` in
//! the wasmos repo for the multi-session roadmap.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeError, RuntimeResult, WitRecord, WitVariant,
};

/// Stable interface name for `wasmcm:host/component-runtime`. Callers
/// look up the registered handler by this string; matches the WIT
/// package + interface path 1:1 so the wasmos runtime can route
/// component imports named `wasmcm:host/component-runtime` here
/// unambiguously.
pub const COMPONENT_RUNTIME_IFACE: &str = "wasmcm:host/component-runtime";

// ─── wasmcm:host/types ────────────────────────────────────────────────
//
// The types interface has no methods — just shared data shapes. Both
// arms of `component-runtime` (args + returns) reference them, so they
// live at the top of this module and auto-marshal through the wasmos
// classifier via `WitBridge` (the trait `#[derive(WitVariant)]` +
// `#[derive(WitRecord)]` blanket-implement).

/// Portable value type matching `wasmcm:host/types.value` — the 7-arm
/// shared value shape the CM host boundary carries. Aggregate types
/// are convention-encoded via `VBytes` (see the WIT source).
///
/// The `#[wit_case("v-i32")]` overrides pin the case names to the
/// wire-visible kebab shape produced by the WIT-side names (`v-i32`,
/// `v-i64`, ...), which the classifier would otherwise auto-derive as
/// `v-i-32` since `WitVariant`'s auto-kebab pass doesn't distinguish
/// `%i32` from `i-32`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum Value {
    /// 32-bit signed integer.
    #[wit_case("v-i32")]
    VI32(i32),
    /// 64-bit signed integer.
    #[wit_case("v-i64")]
    VI64(i64),
    /// 32-bit float.
    #[wit_case("v-f32")]
    VF32(f32),
    /// 64-bit float.
    #[wit_case("v-f64")]
    VF64(f64),
    /// UTF-8 string.
    VString(String),
    /// Opaque byte string — convention-encoding for CM aggregate
    /// types that the boundary doesn't decode.
    VBytes(Vec<u8>),
    /// Null / no value.
    VNull,
}

/// Portable capability grant matching `wasmcm:host/types.capability`.
///
/// `name` is a well-known label (e.g. `"wasi:filesystem"`,
/// `"wasi:network"`); `scope` narrows the grant. Interpretation is
/// host-side — the host maps each grant to concrete linker
/// registrations for the underlying runtime.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Capability {
    /// Well-known capability label.
    pub name: String,
    /// Optional scope string, narrowing the grant's reach.
    pub scope: Option<String>,
}

// ─── wasmcm:host/component-runtime — Session 1 subset ────────────────
//
// The full interface has 5 methods and 2 resources (`component`,
// `instance`). Session 1 lands the shape via one demonstrator method
// (`component-export-names`) with an opaque `u32` id proxy standing in
// for the resource borrow. Sessions 2-3 grow this to the full 5
// methods with real resource-handle semantics (see
// phase-6-8-wasm-cm-recon.md §"Loader-side + WIT-side notes").
//
// The trait is *host-implemented*: a consumer writes a struct whose
// impl block satisfies the async methods, then passes that struct to
// `add_component_runtime_to_wasmos_imports`.

/// Opaque component-resource handle. In Session 2 this becomes a real
/// wit-shaped `resource<component>` handle; today it's a plain `u32`
/// id the host uses to look up its own state.
///
/// Callers are expected to allocate ids in their `compile` impl and
/// return them; the wasmos-side host machinery just passes the number
/// through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComponentId(pub u32);

/// Opaque instance-resource handle. See [`ComponentId`] — same
/// Session 2 upgrade path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InstanceId(pub u32);

/// Errors surfaced by the wasmos-CM host adapter. Kept intentionally
/// narrow for Session 1; the real `wasmcm:host/core-engine.error`
/// variant with per-kind arms lands in Session 2 alongside the
/// `CoreEngineHost` trait port.
#[derive(Debug, thiserror::Error)]
pub enum WasmosCmHostError {
    /// The host implementation reported an application-level failure.
    /// The string is opaque to the wasmos runtime.
    #[error("host-provided error: {0}")]
    Host(String),
    /// A method received a Value whose shape didn't decode into the
    /// expected Rust type (upstream `WitBridge` decode failure). The
    /// string is the classifier's diagnostic verbatim.
    #[error("value-marshal error: {0}")]
    Marshal(String),
}

impl From<WasmosCmHostError> for RuntimeError {
    fn from(err: WasmosCmHostError) -> Self {
        // Bridge into wasmos's runtime error taxonomy. RuntimeError
        // has no dedicated "host-call-failed" variant today; the
        // ad-hoc `msg` constructor tags this as an Internal error
        // with a "wasmos-cm-host" runtime tag preserved in the
        // message so consumers who parse it can distinguish.
        RuntimeError::msg(format!("[{COMPONENT_RUNTIME_IFACE}] {err}"))
    }
}

// ─── Host trait — consumers implement this ─────────────────────────
//
// The trait itself is a plain async-trait: no wasmtime types, no
// generated resource wrappers, no `wasmtime::Result`. A consumer's
// `impl Host for MyHost { ... }` compiles against nothing but this
// crate's types and their own state.

/// Host trait a consumer implements to satisfy the
/// `wasmcm:host/component-runtime` imports.
///
/// Session 1 exposes only one method for shape demonstration; Sessions
/// 2-3 add the remaining four (`compile`, `instantiate`, `invoke`,
/// `instance-export-names`) alongside real resource-handle semantics.
///
/// The trait is deliberately *not* `#[host_iface]`-marked. `#[host_iface]`
/// attaches to `impl` blocks that lift Rust methods into a `HostCall`;
/// this trait is the *shape* consumers implement. The lift happens on
/// the wrapper `impl` block inside [`add_component_runtime_to_wasmos_imports`]
/// so that consumers write plain async-trait methods and don't need to
/// know the macro exists.
#[async_trait]
pub trait ComponentRuntimeHost: Send + Sync + 'static {
    /// Return the exported names on a compiled component.
    ///
    /// Session 1's demonstrator method — chosen because it's the
    /// simplest signature on the interface (no aggregate args, no
    /// error return, no value round-trip).
    async fn component_export_names(&self, component: ComponentId) -> Vec<String>;
}

// ─── Wasmos HostCall lift — this is where #[host_iface] earns its keep ─
//
// The `HostAdapter<H>` wrapper is `#[host_iface]`-marked; the macro
// scans its `impl` block for async methods matching the HostCall
// signature and generates the `impl HostCall for HostAdapter<H>`
// dispatch table.
//
// The generated `call(name, args)` method:
//   1. Matches `name` against the auto-derived kebab-case method name
//      (`"component-export-names"`).
//   2. Decodes each arg from `Value` into the Rust arg type via
//      `WitBridge::from_value` (or the primitive classifier for
//      built-in types like u32).
//   3. Awaits the method, encodes the return value(s) back into
//      `Vec<Value>`, and returns them.
//
// The macro's own tests exercise every code path
// (host_iface_macro.rs, host_iface_containers.rs,
// host_iface_wit_variant.rs in wasmos-runtime-api); the adapter here
// piggybacks on that guarantee — nothing in this file re-derives the
// dispatch by hand.

/// Newtype wrapper that lifts a [`ComponentRuntimeHost`] impl into a
/// wasmos `HostCall` handler. Not part of the public API — callers
/// construct one implicitly via
/// [`add_component_runtime_to_wasmos_imports`].
///
/// Deliberately non-generic — stores an `Arc<dyn ComponentRuntimeHost>`
/// so that `#[host_iface]` (MVP: no generic impl blocks per Phase-6.6
/// macro constraints) can lift the impl block below. Object-safety of
/// the trait is guaranteed by `#[async_trait]`, which lowers
/// `async fn` into `fn -> Pin<Box<dyn Future>>` — object-safe.
struct HostAdapter {
    host: Arc<dyn ComponentRuntimeHost>,
}

#[host_iface]
impl HostAdapter {
    /// Auto-derived method name: `"component-export-names"` (kebab).
    /// Signature satisfies the macro's HostCall-shape recognizer:
    /// `async fn (&self, &mut HostCallContext<'_>, ...args) -> RuntimeResult<Ret>`.
    async fn component_export_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        c: u32,
    ) -> RuntimeResult<Vec<String>> {
        // The u32 comes off the wire as Value::U32 → classifier decodes
        // to u32 → we wrap in the newtype for the trait call. The
        // reverse (ComponentId → u32) happens today via inherent field
        // access; Session 2 introduces a WitBridge impl for ComponentId
        // so the newtype survives the wire round-trip end-to-end.
        Ok(self.host.component_export_names(ComponentId(c)).await)
    }
}

/// Install the given [`ComponentRuntimeHost`] implementation on a
/// wasmos [`HostImports`] under the standard
/// `"wasmcm:host/component-runtime"` interface name.
///
/// This is the wasmos analogue of `hosts/rust-cm`'s
/// `add_component_runtime_to_linker` — swap the wasmtime `Linker` for
/// a wasmos `HostImports`, and the wasmtime host-trait bake-in for a
/// plain async-trait the consumer wrote against this crate's types.
///
/// # Example
/// ```ignore
/// use std::sync::Arc;
/// use wasmcm_cmhost_wasmos::{
///     add_component_runtime_to_wasmos_imports, ComponentId, ComponentRuntimeHost,
/// };
/// use wasmos_runtime_api::HostImports;
///
/// struct MyHost;
///
/// #[async_trait::async_trait]
/// impl ComponentRuntimeHost for MyHost {
///     async fn component_export_names(&self, _c: ComponentId) -> Vec<String> {
///         vec!["run".into()]
///     }
/// }
///
/// let mut imports = HostImports::new();
/// add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(MyHost));
/// // `imports` now dispatches "wasmcm:host/component-runtime" calls
/// // to MyHost. Hand it to any wasmos runtime — wasmtime, WAMR,
/// // browser — via ExecutionContext::with_host_imports.
/// ```
pub fn add_component_runtime_to_wasmos_imports<H: ComponentRuntimeHost>(
    imports: &mut HostImports,
    host: Arc<H>,
) {
    // Erase to `Arc<dyn ComponentRuntimeHost>` at the boundary so the
    // #[host_iface]-marked adapter can stay non-generic (MVP constraint).
    let adapter = HostAdapter { host: host as Arc<dyn ComponentRuntimeHost> };
    // Take-and-put shuffle: HostImports::register is a builder (moves
    // self), but our helper takes &mut for ergonomic call-site. Swap
    // in a fresh empty instance, register onto the owned value, put
    // the built result back. The fresh HostImports never receives a
    // handler, so nothing is lost.
    let owned = std::mem::take(imports);
    *imports = owned.register(COMPONENT_RUNTIME_IFACE, Arc::new(adapter));
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_runtime_api::{Value as WValue, WitBridge};

    // ─── Types round-trip through WitBridge ──────────────────────

    #[test]
    fn value_v_i32_round_trips() {
        let v = Value::VI32(-7);
        let wire = v.to_value();
        assert_eq!(
            wire,
            WValue::Variant {
                discriminant: "v-i32".into(),
                payload: Some(Box::new(WValue::S32(-7))),
            }
        );
        assert_eq!(Value::from_value(wire).unwrap(), Value::VI32(-7));
    }

    #[test]
    fn value_v_null_round_trips() {
        let v = Value::VNull;
        let wire = v.to_value();
        assert_eq!(
            wire,
            WValue::Variant {
                discriminant: "v-null".into(),
                payload: None,
            }
        );
        assert_eq!(Value::from_value(wire).unwrap(), Value::VNull);
    }

    #[test]
    fn capability_round_trips_with_scope() {
        let c = Capability {
            name: "wasi:filesystem".into(),
            scope: Some("/tmp".into()),
        };
        let wire = c.clone().to_value();
        assert_eq!(Capability::from_value(wire).unwrap(), c);
    }

    #[test]
    fn capability_round_trips_without_scope() {
        let c = Capability {
            name: "wasi:network".into(),
            scope: None,
        };
        let wire = c.clone().to_value();
        assert_eq!(Capability::from_value(wire).unwrap(), c);
    }
}
