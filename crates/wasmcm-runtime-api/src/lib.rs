//! `wasmcm-runtime-api` — the `ComponentRuntime` provider boundary.
//!
//! Per [ADR-014](../../../docs/decisions/ADR-014-provider-architecture.md).
//!
//! # Position in the stack
//!
//! ```text
//!                    consumer (adapter-wasm-cm, application code)
//!                                      |
//!                    trait ComponentRuntime  ← this crate
//!                                      |
//!                +---------------------+---------------------+
//!                |                                           |
//!                v                                           v
//!         Native providers                            Portable providers
//!         (hosts/rust-cm, …)                          (wasmcm-runtime + HostEngine)
//!                |                                           |
//!                v                                           v
//!         wasmtime::component::*                       trait HostEngine
//!                                                       (wasmcm-host-api)
//! ```
//!
//! # Boundary rules
//!
//! 1. **No Core-Wasm primitives.** `ComponentRuntime` speaks only
//!    Component Model concepts. Core operations (module compile,
//!    memory read/write, `define_host_func`, …) belong on
//!    [`wasmcm-host-api`](../../wasmcm-host-api)'s `HostEngine` trait
//!    and are visible ONLY to portable providers.
//! 2. **No engine-specific types.** All handles are opaque
//!    associated types on the trait. Consumers never see
//!    `wasmtime::Component`, `wamr_sys::wasm_module_inst_t`, etc.
//! 3. **Provider observability.** Every impl carries a
//!    [`PROVIDER_ID`][ProviderInfo::name] constant and returns a
//!    [`ProviderInfo`] from [`ComponentRuntime::describe`]. The
//!    provider-selection layer (ADR-014 §9) and WasmOS introspection
//!    (ADR-014 §10) consume this uniformly.
//! 4. **Peer of `wasmcm-host-api`, never merged.** The two traits
//!    describe orthogonal contracts (consumer-facing vs.
//!    portable-impl-facing). Merging them would collapse the
//!    provider taxonomy this ADR exists to enforce.
//!
//! # Version history
//!
//! - **0.2.0 (2026-07-27)** — [`ComponentValue`] and [`ImportBag`] leave
//!   their Phase-1 placeholder shapes. `ComponentValue` grows to the
//!   full 23-arm variant set (bool / integers / floats / char / string /
//!   list / record / tuple / variant / enum / option / result / flags /
//!   own / borrow), aligned arm-for-arm with `wasmcm_canonical::ComponentValue`
//!   and the peer WIT `wasmcm:host/component-runtime@0.2.0` at
//!   [`wit/component-runtime.wit`](../../../wit/component-runtime.wit).
//!   [`ImportBag`] gains its concrete two-tier shape (value bag +
//!   instance/callback bag) with builder methods (`add_value_import`,
//!   `add_instance_import`, `add_host_callback`, etc.). The trait
//!   signatures do not change — only the two shared value types leave
//!   placeholder.
//! - **0.1.0** — trait skeleton and provider descriptor only. Placeholder
//!   `ComponentValue::Placeholder` arm and empty `ImportBag`.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

pub mod value;

pub use value::{
    ComponentValue, HostCallbackDispatch, HostCallbackError, HostCallbackMemory, HostProviderId,
    ImportBag, InstanceRef, SatisfyingSource, StringEncoding,
};

/// The consumer-facing Component Model provider trait.
///
/// See [`crate`] docs for the boundary rules. Every WasmCM
/// deployment picks one implementation of this trait via the
/// provider-selection layer (ADR-014 §9).
///
/// The associated types are opaque — consumers never inspect them.
/// Native providers back them with engine handles
/// (`wasmtime::component::Component`, etc.); portable providers back
/// them with WasmCM-internal handles.
///
/// **Phase-1 note.** The full method set will grow in Phase 2 to
/// cover resources, canonical-ABI wire ops, and lifecycle hooks.
/// The skeleton here is deliberately narrow — enough to lock the
/// trait shape, not enough to migrate callers. See
/// [`docs/component-runtime-interface.md`](../../../docs/component-runtime-interface.md)
/// for the WIT peer and full-surface reference.
pub trait ComponentRuntime {
    /// Opaque handle for a compiled component.
    type ComponentHandle;

    /// Opaque handle for an instantiated component.
    type InstanceHandle;

    /// Opaque handle for an export function.
    type FuncHandle;

    /// Provider-specific error type. Consumers get a `Display`
    /// message; internals may downcast in provider-aware code.
    type Error: core::fmt::Display;

    /// Return the provider descriptor for introspection.
    ///
    /// MUST be cheap and side-effect-free — introspection layers
    /// may call it once per instance or per invocation.
    fn describe(&self) -> ProviderInfo;

    /// Compile a component-encoded blob.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if `bytes` is not a valid Component
    /// Model binary (bad magic/version, malformed sections, unsupported
    /// feature), or if the backing engine cannot admit the component
    /// (internal parser/allocator failure, provider lock poisoning).
    /// The concrete variant is provider-specific — callers should treat
    /// it as opaque and surface the `Display` message.
    fn compile(&self, bytes: &[u8]) -> Result<Self::ComponentHandle, Self::Error>;

    /// Instantiate a compiled component with a bag of satisfying
    /// imports.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if `component` did not originate from
    /// this provider (handle mixing), if `imports` fail to satisfy the
    /// component's declared imports (missing entries, type or arity
    /// mismatch), if the component traps during its `start` function,
    /// or if the provider cannot yet translate a non-empty
    /// [`ImportBag`] shape it hasn't wired up (Phase-milestoned
    /// `Unsupported`-style variant).
    fn instantiate(
        &mut self,
        component: &Self::ComponentHandle,
        imports: &ImportBag,
    ) -> Result<Self::InstanceHandle, Self::Error>;

    /// Look up an exported function by WIT-level name.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if `instance` did not originate from
    /// this provider (handle mixing) or if no export named `name` is
    /// present on the instance. A missing-export error is the one
    /// callers typically want to handle specifically (e.g. probe for
    /// optional exports); provider- or lock-level failures should be
    /// propagated.
    fn get_export(
        &self,
        instance: &Self::InstanceHandle,
        name: &str,
    ) -> Result<Self::FuncHandle, Self::Error>;

    /// Invoke an exported function with component-level values.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if `f` is stale or foreign to this
    /// provider, if `args` fail to lower into the function's declared
    /// parameter types (arity/type mismatch, out-of-range integers,
    /// unpaired `own`/`borrow` handles), if a [`ComponentValue`] arm
    /// isn't yet lowerable by this provider (`Unsupported`-style
    /// variant), or if the guest traps during execution.
    fn call(
        &mut self,
        f: &Self::FuncHandle,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, Self::Error>;
}

/// Descriptor for one `ComponentRuntime` implementation.
///
/// Consumed by:
///
/// - the provider-selection layer to match a `native | portable |
///   auto` request against available impls (ADR-014 §9);
/// - the WasmOS service graph to report the resolved provider
///   (ADR-014 §10);
/// - differential tests to route the same fixture through multiple
///   backends and label divergences (ADR-014 §11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderInfo {
    /// Stable identifier for the provider, e.g. `"wasmtime-native"`
    /// or `"wasmcm-portable"`. Match on this in selection code;
    /// never parse it for structure.
    pub name: &'static str,

    /// Which of the two ADR-014 provider classes this impl belongs
    /// to.
    pub kind: ProviderKind,

    /// For portable providers, the name of the Core Wasm engine
    /// underneath (`"wasmtime"`, `"wamr"`, `"chicory"`, `"browser"`).
    /// Always `None` for native providers.
    pub core_runtime: Option<&'static str>,

    /// The `wit/core-engine.wit` semver this provider was built
    /// against. Adapters may cross-check at construction.
    pub wit_version: (u16, u16, u16),
}

/// The two provider classes defined by ADR-014.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    /// Delegates to a runtime's native Component Model
    /// implementation.
    Native,

    /// WasmCM's own CM implementation, over a Core Wasm HAL.
    Portable,
}

/// The `ProviderInfo::wit_version` the crate targets.
///
/// Bumped to `(0, 2, 0)` when [`ComponentValue`] and [`ImportBag`] left
/// their Phase-1 placeholder shapes (see the top-of-file version history).
/// Matches the peer WIT `wasmcm:host/component-runtime@0.2.0` at
/// [`wit/component-runtime.wit`](../../../wit/component-runtime.wit).
pub const COMPONENT_RUNTIME_WIT_VERSION: (u16, u16, u16) = (0, 2, 0);
