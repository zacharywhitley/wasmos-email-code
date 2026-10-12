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
//! * `WasmcmValue` + `Capability` from `wasmcm:host/types` become plain Rust
//!   types with `#[derive(WitVariant)]` / `#[derive(WitRecord)]`; they
//!   auto-marshal to/from `wasmos_runtime_api::Value` via `WitBridge`.
//! * Resources (`component`, `instance`) are `#[derive(HostResourceType)]`
//!   zero-sized markers; trait methods take/return `Resource<Component>`
//!   / `Resource<Instance>` which `#[host_iface]` classifies through
//!   the `HostCallContext` typed-resource path.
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
//! # Landing history
//!
//! * **Session 1** (2026-08-30) — skeleton + `wasmcm:host/types` port
//!   + `component-export-names` demonstrator with `u32` id proxies.
//! * **Session 2** (this landing) — real resource-handle marshaling
//!   via `Resource<Component>` / `Resource<Instance>` +
//!   `#[derive(HostResourceType)]`; the remaining four
//!   `component-runtime` methods (`compile`, `instantiate`, `invoke`,
//!   `instance-export-names`); a broader `WasmcmError` enum matching
//!   the top-level arms of `wasmcm:host/core-engine.error`
//!   (`trap-code` variant substructure deferred to Session 3 with the
//!   full core-engine port).
//! * **Session 3** (planned) — `wasmcm:host/core-engine` interface
//!   port (5 resources, ~15 methods) + full `trap-code` variant.
//! * **Session 4** (planned) — API polish + migration guide +
//!   `hosts/rust-cm` bindgen! deprecation path.
//!
//! See `docs/design/runtime-abstraction/phase-6-8-wasm-cm-recon.md` in
//! the wasmos repo for the multi-session roadmap.

#![deny(unsafe_code)]
#![warn(missing_docs)]

/// `wasmcm:host/core-engine` port (Session 3). Lives in its own
/// module because the surface is ~3x the size of `component-runtime`
/// (7 resources, ~15 types, 32 methods) and would drown the crate
/// root otherwise.
pub mod core_engine;
/// Phase 2 native driver — service-agnostic adapter between the
/// `wit-js-bindgen` runtime-guest `driver` object contract and
/// `wasmos-runtime-api`'s HostImports/HostCall dispatch. See
/// module docs for the architecture + Phase-2 scope.
pub mod native_driver;
pub use core_engine::{
    add_core_engine_to_wasmos_imports, CoreEngineHost, CoreInstance, CoreValType, CoreValue,
    EngineCapabilities, ExportDescriptor, ExternBinding, ExternImport, ExternalType, FuncBinding,
    FuncType, Function, Global, GlobalType, GuestDispatch, ImportDescriptor, ImportKey, Memory,
    MemoryType, Module, Table, TableType, TrapCode, V128Payload, CORE_ENGINE_IFACE,
};

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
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
pub enum WasmcmValue {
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

// ─── Resource marker types ────────────────────────────────────────────
//
// Each WIT `resource` declaration on `wasmcm:host/component-runtime`
// gets a zero-sized Rust marker type carrying its `(INTERFACE, NAME)`
// pair through `#[derive(HostResourceType)]`. The macro derives only
// the trait impl — the type stays a phantom marker consumers never
// construct as a value.
//
// The `Resource<T>` typed handle then wraps them:
//     `Resource<Component>`  ↔  wire `Value::Resource { .. }` for
//                               `wasmcm:host/component-runtime.component`
//     `Resource<Instance>`   ↔  wire `Value::Resource { .. }` for
//                               `wasmcm:host/component-runtime.instance`
//
// The `#[host_iface]` classifier recognises the `Resource<T>` shape
// (Phase 6.7.e) and emits ctx-mediated lift/lower automatically.

/// Zero-sized marker for the WIT `resource component` on
/// `wasmcm:host/component-runtime`. Consumers never construct a value
/// of this type — they hand around `Resource<Component>` handles.
#[derive(HostResourceType)]
#[wit_resource(interface = "wasmcm:host/component-runtime", name = "component")]
pub struct Component;

/// Zero-sized marker for the WIT `resource instance` on
/// `wasmcm:host/component-runtime`. Consumers never construct a value
/// of this type — they hand around `Resource<Instance>` handles.
#[derive(HostResourceType)]
#[wit_resource(interface = "wasmcm:host/component-runtime", name = "instance")]
pub struct Instance;

/// Errors surfaced by the wasmos-CM host adapter — 1:1 with the
/// top-level arms of `wasmcm:host/core-engine.error`. Consumers
/// implementing [`ComponentRuntimeHost`] return this enum; the
/// adapter converts to `RuntimeError` at the boundary.
///
/// The `trap-code` inner variant on `core-engine.error.trap(trap-code)`
/// is folded into a `String` for now — the full 11-arm `trap-code`
/// enum lands in Session 3 alongside the `CoreEngineHost` port that
/// actually needs it in method signatures.
#[derive(Debug, thiserror::Error)]
pub enum WasmcmError {
    /// Bytes rejected during parse — matches `error.malformed`.
    #[error("malformed: {0}")]
    Malformed(String),
    /// Structural validation failed — matches `error.invalid`.
    #[error("invalid: {0}")]
    Invalid(String),
    /// Linking failed — matches `error.unlinkable`.
    #[error("unlinkable: {0}")]
    Unlinkable(String),
    /// Instantiation-time failure (start trap, resource-table init) —
    /// matches `error.uninstantiable`.
    #[error("uninstantiable: {0}")]
    Uninstantiable(String),
    /// Compile-time failure — matches `error.compile`.
    #[error("compile: {0}")]
    Compile(String),
    /// Runtime trap — matches `error.trap(trap-code)`; full trap-code
    /// variant lands in Session 3.
    #[error("trap: {0}")]
    Trap(String),
    /// Feature the host doesn't implement — matches
    /// `error.unsupported-feature`.
    #[error("unsupported feature: {0}")]
    UnsupportedFeature(String),
    /// Resource handle didn't resolve — matches
    /// `error.invalid-handle`.
    #[error("invalid handle")]
    InvalidHandle,
    /// I/O boundary failure — matches `error.io(string)`.
    #[error("io: {0}")]
    Io(String),
    /// Value-marshal (WitBridge decode) failure — not a
    /// core-engine.error arm; surfaced when the adapter itself hits
    /// a decoding error before reaching the host impl.
    #[error("value-marshal error: {0}")]
    Marshal(String),
}

impl From<WasmcmError> for RuntimeError {
    fn from(err: WasmcmError) -> Self {
        // Bridge into wasmos's runtime error taxonomy. RuntimeError
        // has no dedicated "host-call-failed" variant today; the
        // ad-hoc `msg` constructor tags this as an Internal error
        // with the interface name preserved so consumers who parse
        // the message can distinguish. Session 3 revisits this when
        // the core-engine port lands and the enum grows.
        RuntimeError::msg(format!("[{COMPONENT_RUNTIME_IFACE}] {err}"))
    }
}

// ─── Host trait — consumers implement this ─────────────────────────
//
// The trait itself is a plain async-trait: no wasmtime types, no
// generated resource wrappers, no `wasmtime::Result`. A consumer's
// `impl ComponentRuntimeHost for MyHost { ... }` compiles against
// nothing but this crate's types and their own state.
//
// Method signatures follow the WIT interface 1:1:
//   compile: func(bytes: list<u8>) -> result<component, error>
//   instantiate: func(c: borrow<component>, caps: list<capability>)
//                -> result<instance, error>
//   invoke: func(i: borrow<instance>, export-name: string,
//                args: list<value>) -> result<list<value>, error>
//   component-export-names: func(c: borrow<component>) -> list<string>
//   instance-export-names: func(i: borrow<instance>) -> list<string>

/// Host trait a consumer implements to satisfy the
/// `wasmcm:host/component-runtime` imports. The 5-method surface
/// mirrors the WIT interface's shape 1:1.
///
/// Consumers implementing this trait own their component / instance
/// registries; the wasmos-side adapter round-trips only the rep
/// (`u32` via `Resource<T>::handle()`) across the wire. Sessions 2
/// takes the WIT `borrow<component>` / `borrow<instance>` semantics
/// literally at the type level — the consumer's implementation is
/// free to lock its own state around the rep without caring about
/// wasmos-side handle lifetimes.
///
/// The trait is deliberately *not* `#[host_iface]`-marked.
/// `#[host_iface]` attaches to `impl` blocks that lift Rust methods
/// into a `HostCall`; this trait is the *shape* consumers implement.
/// The lift happens on the wrapper `impl` block inside
/// [`add_component_runtime_to_wasmos_imports`] so consumers write
/// plain async-trait methods and don't need to know the macro exists.
#[async_trait]
pub trait ComponentRuntimeHost: Send + Sync + 'static {
    /// Compile component bytes into a `Component` resource. Symmetric
    /// with `core-engine.compile`. The consumer allocates a rep and
    /// returns a `Resource<Component>` wrapping it.
    async fn compile(&self, bytes: Vec<u8>) -> Result<Resource<Component>, WasmcmError>;

    /// Instantiate a compiled `Component` with the given capability
    /// grants. Capability translation is host-specific — the host
    /// maps portable labels (`"wasi:filesystem"`, ...) to concrete
    /// linker registrations for the underlying runtime.
    async fn instantiate(
        &self,
        component: Resource<Component>,
        caps: Vec<Capability>,
    ) -> Result<Resource<Instance>, WasmcmError>;

    /// Invoke a named export on a live `Instance`. Aggregate arg /
    /// return values are convention-encoded via `Value::VBytes` —
    /// richer types are the caller's concern.
    async fn invoke(
        &self,
        instance: Resource<Instance>,
        export_name: String,
        args: Vec<WasmcmValue>,
    ) -> Result<Vec<WasmcmValue>, WasmcmError>;

    /// Enumerate the exported names on a compiled `Component`
    /// (available before instantiation).
    async fn component_export_names(&self, component: Resource<Component>) -> Vec<String>;

    /// Enumerate the exported names on a live `Instance`.
    async fn instance_export_names(&self, instance: Resource<Instance>) -> Vec<String>;
}

// ─── Wasmos HostCall lift — this is where #[host_iface] earns its keep ─
//
// The `HostAdapter` wrapper is `#[host_iface]`-marked; the macro
// scans its `impl` block for async methods matching the HostCall
// signature and generates the `impl HostCall for HostAdapter`
// dispatch table.
//
// For each method the generated `call(name, args)`:
//   1. Matches `name` against the auto-derived kebab-case method name.
//   2. Decodes each arg from `Value` into the Rust arg type — for
//      `Resource<T>` args it calls `ctx.typed_resource_rep::<T>(&v)`
//      and reconstructs the handle via `Resource::from_raw(rep, true)`.
//   3. Awaits the method, converts errors via `?` (relies on the
//      `From<WasmcmError> for RuntimeError` above), then encodes each
//      return value — for `Resource<T>` returns it calls
//      `ctx.new_typed_resource::<T>(handle.handle())`.
//
// The macro's own tests exercise every code path
// (host_iface_macro.rs, host_iface_containers.rs,
// host_iface_wit_variant.rs, host_iface_resource.rs in
// wasmos-runtime-api); the adapter here piggybacks on that guarantee
// — nothing in this file re-derives the dispatch by hand.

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
    /// Auto-derived method name: `"compile"`.
    async fn compile(
        &self,
        _ctx: &mut HostCallContext<'_>,
        bytes: Vec<u8>,
    ) -> RuntimeResult<Resource<Component>> {
        Ok(self.host.compile(bytes).await?)
    }

    /// Auto-derived method name: `"instantiate"`.
    async fn instantiate(
        &self,
        _ctx: &mut HostCallContext<'_>,
        component: Resource<Component>,
        caps: Vec<Capability>,
    ) -> RuntimeResult<Resource<Instance>> {
        Ok(self.host.instantiate(component, caps).await?)
    }

    /// Auto-derived method name: `"invoke"`.
    async fn invoke(
        &self,
        _ctx: &mut HostCallContext<'_>,
        instance: Resource<Instance>,
        export_name: String,
        args: Vec<WasmcmValue>,
    ) -> RuntimeResult<Vec<WasmcmValue>> {
        Ok(self.host.invoke(instance, export_name, args).await?)
    }

    /// Auto-derived method name: `"component-export-names"`.
    async fn component_export_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        component: Resource<Component>,
    ) -> RuntimeResult<Vec<String>> {
        Ok(self.host.component_export_names(component).await)
    }

    /// Auto-derived method name: `"instance-export-names"`.
    async fn instance_export_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        instance: Resource<Instance>,
    ) -> RuntimeResult<Vec<String>> {
        Ok(self.host.instance_export_names(instance).await)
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
///     add_component_runtime_to_wasmos_imports, Capability, Component, ComponentRuntimeHost,
///     Instance, WasmcmValue, WasmcmError,
/// };
/// use wasmos_runtime_api::{HostImports, Resource};
///
/// struct MyHost;
///
/// #[async_trait::async_trait]
/// impl ComponentRuntimeHost for MyHost {
///     async fn compile(&self, _bytes: Vec<u8>) -> Result<Resource<Component>, WasmcmError> {
///         Ok(Resource::<Component>::from_raw(1, true))
///     }
///     async fn instantiate(
///         &self,
///         _c: Resource<Component>,
///         _caps: Vec<Capability>,
///     ) -> Result<Resource<Instance>, WasmcmError> {
///         Ok(Resource::<Instance>::from_raw(1, true))
///     }
///     async fn invoke(
///         &self,
///         _i: Resource<Instance>,
///         _name: String,
///         _args: Vec<WasmcmValue>,
///     ) -> Result<Vec<WasmcmValue>, WasmcmError> {
///         Ok(vec![])
///     }
///     async fn component_export_names(&self, _c: Resource<Component>) -> Vec<String> {
///         vec!["run".into()]
///     }
///     async fn instance_export_names(&self, _i: Resource<Instance>) -> Vec<String> {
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
    let adapter = HostAdapter {
        host: host as Arc<dyn ComponentRuntimeHost>,
    };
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
        let v = WasmcmValue::VI32(-7);
        let wire = v.to_value();
        assert_eq!(
            wire,
            WValue::Variant {
                discriminant: "v-i32".into(),
                payload: Some(Box::new(WValue::S32(-7))),
            }
        );
        assert_eq!(
            WasmcmValue::from_value(wire).unwrap(),
            WasmcmValue::VI32(-7)
        );
    }

    #[test]
    fn value_v_null_round_trips() {
        let v = WasmcmValue::VNull;
        let wire = v.to_value();
        assert_eq!(
            wire,
            WValue::Variant {
                discriminant: "v-null".into(),
                payload: None,
            }
        );
        assert_eq!(WasmcmValue::from_value(wire).unwrap(), WasmcmValue::VNull);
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

    // ─── Resource marker types wire the right (INTERFACE, NAME) ───

    #[test]
    fn component_marker_has_interface_and_name() {
        assert_eq!(Component::INTERFACE, "wasmcm:host/component-runtime");
        assert_eq!(Component::NAME, "component");
    }

    #[test]
    fn instance_marker_has_interface_and_name() {
        assert_eq!(Instance::INTERFACE, "wasmcm:host/component-runtime");
        assert_eq!(Instance::NAME, "instance");
    }

    // ─── WasmcmError → RuntimeError bridge preserves message ───

    #[test]
    fn wasmcm_error_bridges_to_runtime_error_with_iface_tag() {
        let e = WasmcmError::Compile("bad opcode".into());
        let re: RuntimeError = e.into();
        let msg = re.to_string();
        assert!(msg.contains("wasmcm:host/component-runtime"), "msg: {msg}");
        assert!(msg.contains("bad opcode"), "msg: {msg}");
    }

    #[test]
    fn wasmcm_error_invalid_handle_no_string_payload() {
        // InvalidHandle has no payload — verify the error stringifies
        // cleanly (thiserror derive would panic on missing fmt args).
        let e = WasmcmError::InvalidHandle;
        assert_eq!(e.to_string(), "invalid handle");
    }
}
