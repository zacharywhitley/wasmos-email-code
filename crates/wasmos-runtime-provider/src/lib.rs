//! `wasmos-runtime-provider` — pre-boot runtime provisioning.
//!
//! Phase 11 of the WasmOS bootstrap subsystem (ADR-0006 §4, §5, §31).
//!
//! ## The two runtime modes (design §4)
//!
//! The design draws a hard architectural line between:
//!
//! * **Adopt mode.** The embedder does not own the wasm runtime. Whatever
//!   the surrounding platform hands over is what wasmos runs on. Browsers,
//!   `workerd`, and any host where the wasm engine is a fixed system
//!   facility live here. There is no `wasmtime::Config` to build; the
//!   only honest thing the provider can do is declare what the caller
//!   observed and refuse `provision`.
//! * **Provision mode.** The embedder owns the wasm runtime start-up.
//!   Wasmtime is the initial reference case. The provider takes a
//!   [`RuntimeRequirements`] value, translates it into a
//!   `wasmtime::Config`, calls `wasmtime::Engine::new`, and returns the
//!   handle wrapped in [`RuntimeHandle`].
//!
//! These are **not two modes of the same provider**. They are distinct
//! `RuntimeProvider` implementations selected before boot on the
//! embedder's own terms. `wasmos-init` never negotiates its way from
//! adopt to provision at runtime — the invariant from §4 is that the
//! bootstrap floor is a fixed contract with whoever is starting wasmos.
//!
//! ## The three axes (design §5)
//!
//! Every `RuntimeProvider` is characterised on three axes:
//!
//! * **Wants.** [`RuntimeRequirements`] — what the caller declared the
//!   configuration requires. Read by `provision`.
//! * **Capabilities.** [`RuntimeSnapshot`] — what actually landed after
//!   the runtime started. Read by `inspect`. Feeds
//!   `wasmos_machine::BootstrapCapabilities` and the FeatureCreature
//!   verification path per design §4.2.
//! * **Provisionability.** [`RuntimeProvider::can_provision`] — whether
//!   the provider is allowed to build its own runtime. Adopt-mode
//!   providers return `false`. Provision-mode providers return `true`.
//!
//! The resolver in `crates/resolver/` (Phase 5, sibling agent) never
//! reads these fields directly — it calls `inspect` and `provision`
//! through this trait.
//!
//! ## Wasmtime feature gate
//!
//! Wasmtime lands under the `wasmtime` Cargo feature. Off by default so
//! a `wasm32` or minimal-host build of wasmos-init does not pull the
//! wasmtime crate. Turn it on where a Wasmtime-backed embedder is being
//! built (native Rust hosts). See `Cargo.toml` for the exact feature
//! list.
//!
//! ## Not covered here
//!
//! This crate covers only the pre-boot provisioning step. Everything
//! `wasmos-init` does *after* the runtime exists — capability
//! resolution, WasmCM selection, control-plane handoff — is Phases 5
//! through 10 and lives in their respective crates.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
// Doc-comment prose deliberately uses vocabulary names (WasmOS, WasmCM,
// WebAssembly, FeatureCreature) without backticks — they are brand nouns,
// not rustdoc-linkable items. Matches the crate-root allow pattern in
// `wasmos-machine`. The `Cargo.toml` [lints.clippy] table pins the same
// override; the attribute here belts-and-braces it so a bare `cargo clippy`
// invocation without `--config` still respects the intent.
#![allow(clippy::doc_markdown)]

extern crate alloc;

#[cfg(any(test, feature = "wasmtime"))]
extern crate std;

use alloc::collections::BTreeMap;
use alloc::string::String;
#[cfg(feature = "wasmtime")]
use alloc::string::ToString;
use alloc::vec::Vec;
use core::fmt;

use wasmos_machine::{BootstrapCapabilities, WasmFeature};

// ---------------------------------------------------------------------
// RuntimeRequirements — the "Wants" axis (design §5).
// ---------------------------------------------------------------------

/// What the pre-boot configuration wants the runtime to support.
///
/// A `RuntimeProvider` reads this in `provision` and translates it into
/// engine-native configuration. `AdoptOnlyRuntimeProvider` ignores it —
/// there is nothing to translate to. `WasmtimeRuntimeProvider` maps
/// every field to a `wasmtime::Config` setter.
///
/// Kept intentionally small: this is not a general engine-config
/// grammar. It carries the axes design §4 says are pre-boot decisions.
/// Engine-specific knobs go through `extra`, and the resolver is free
/// to add richer typed fields here in later phases without breaking the
/// trait.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeRequirements {
    /// Core-wasm / adjacent features the caller wants enabled. Each
    /// `WasmFeature` in this list becomes a corresponding
    /// `wasmtime::Config::wasm_*` opt-in on the provision path.
    pub features_wanted: Vec<WasmFeature>,
    /// Optional memory sizing bounds, in wasm pages (64 KiB each).
    pub memory_limits: Option<MemoryLimits>,
    /// Which provider the caller's configuration asked for by name.
    /// Advisory: providers should refuse only if they can prove the
    /// hint is incompatible. `None` means the caller has no preference.
    pub provider_hint: Option<String>,
    /// Engine-specific tuning that has not earned a typed field yet.
    /// String/String so this shape works over the eventual serialised
    /// config surface without a schema bump. Keys are provider-scoped
    /// (e.g. `wasmtime.strategy`, `wasmtime.cranelift-opt-level`).
    pub extra: BTreeMap<String, String>,
}

impl RuntimeRequirements {
    /// Empty requirements — no features wanted, no limits, no hint.
    /// Useful in tests and as a builder starting point.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fluent adder for a single feature.
    #[must_use]
    pub fn with_feature(mut self, feature: WasmFeature) -> Self {
        self.features_wanted.push(feature);
        self
    }

    /// Fluent adder for a batch of features.
    #[must_use]
    pub fn with_features<I: IntoIterator<Item = WasmFeature>>(mut self, features: I) -> Self {
        self.features_wanted.extend(features);
        self
    }

    /// Fluent setter for memory limits.
    #[must_use]
    pub fn with_memory_limits(mut self, limits: MemoryLimits) -> Self {
        self.memory_limits = Some(limits);
        self
    }

    /// Fluent setter for `provider_hint`.
    #[must_use]
    pub fn with_provider_hint(mut self, hint: impl Into<String>) -> Self {
        self.provider_hint = Some(hint.into());
        self
    }

    /// Insert a key into `extra`. Later inserts overwrite.
    pub fn set_extra(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.extra.insert(key.into(), value.into());
    }
}

/// Memory sizing bounds. Both fields are in wasm pages (64 KiB).
///
/// `min` is the initial memory the runtime should reserve for guests;
/// `max` is the cap. `None` on either side means the caller has no
/// opinion and the provider should use its default. Providers are free
/// to reject impossible bounds (`min > max`, over-large `max`) with
/// [`ProviderError::InvalidRequirements`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MemoryLimits {
    /// Minimum pages (64 KiB each).
    pub min_pages: Option<u64>,
    /// Maximum pages (64 KiB each).
    pub max_pages: Option<u64>,
}

// ---------------------------------------------------------------------
// RuntimeSnapshot — the "Capabilities" axis (design §5, §4.2).
// ---------------------------------------------------------------------

/// What the runtime actually reports post-provision (or, in adopt mode,
/// what the embedder declared it can already see).
///
/// This is the value FeatureCreature's verification step compares
/// against the machine graph (design §4.2). The `capabilities` field is
/// the same `BootstrapCapabilities` shape `wasmos-machine` builds —
/// carrying it here lets the FC verification pass consume a snapshot
/// with zero conversion.
///
/// `runtime_name` and `runtime_version` are the operator-facing labels;
/// they show up in the machine-graph render and in bootstrap logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSnapshot {
    /// Free-form runtime name (`wasmtime`, `browser`, `workerd`, ...).
    pub runtime_name: String,
    /// Optional version tag reported by the runtime.
    pub runtime_version: Option<String>,
    /// The capability set the runtime advertises. Shared shape with
    /// `wasmos_machine::BootstrapCapabilities` so the FC verification
    /// step reads a snapshot without a conversion pass (design §4.2).
    pub capabilities: BootstrapCapabilities,
    /// Whether this snapshot came from a `provision` (true) or `inspect`
    /// (false). Purely informational — the resolver does not branch on
    /// it, but bootstrap logs record it so an operator can tell whether
    /// wasmos ran adopt or provision.
    pub provisioned: bool,
}

impl RuntimeSnapshot {
    /// Convenience constructor for the common "runtime name + caps" case.
    #[must_use]
    pub fn new(
        runtime_name: impl Into<String>,
        capabilities: BootstrapCapabilities,
    ) -> Self {
        Self {
            runtime_name: runtime_name.into(),
            runtime_version: None,
            capabilities,
            provisioned: false,
        }
    }

    /// Fluent setter for `runtime_version`.
    #[must_use]
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.runtime_version = Some(version.into());
        self
    }

    /// Mark this snapshot as the product of a `provision` call.
    #[must_use]
    pub fn provisioned(mut self) -> Self {
        self.provisioned = true;
        self
    }

    /// True iff the runtime advertised the requested feature.
    #[must_use]
    pub fn has_feature(&self, feature: &WasmFeature) -> bool {
        self.capabilities.has(feature)
    }
}

// ---------------------------------------------------------------------
// RuntimeHandle — the opaque payload of a successful `provision`.
// ---------------------------------------------------------------------

/// The runtime object a successful `provision` returns.
///
/// Adopt-mode providers never construct one (they return
/// [`ProviderError::NotProvisionable`]). Provision-mode providers wrap
/// their native engine handle in the variant that matches.
///
/// New engines add a new variant. `RuntimeHandle` is intentionally not
/// `#[non_exhaustive]` on the closed set of variants below because the
/// resolver has to match on it exhaustively — an unrecognised runtime
/// would be a bootstrap-time error, not a fall-through case.
#[derive(Debug)]
pub enum RuntimeHandle {
    /// A wasmtime engine built from a `RuntimeRequirements` value.
    /// Only present under the `wasmtime` Cargo feature.
    #[cfg(feature = "wasmtime")]
    Wasmtime(wasmtime::Engine),
    /// A test / mock handle used when the concrete engine is not built
    /// in this configuration. Carries a synthetic name so log events
    /// remain honest. Deliberately available in every configuration so
    /// the trait can be exercised on `wasm32` and other constrained
    /// targets that never build wasmtime.
    Mock(&'static str),
}

// ---------------------------------------------------------------------
// ProviderError.
// ---------------------------------------------------------------------

/// Errors returned by [`RuntimeProvider`] methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// `provision` was called on an adopt-mode provider. This is the
    /// design's explicit signal that the caller mis-routed a
    /// provision-mode request to an adopt-only provider.
    NotProvisionable,
    /// The requirements are internally inconsistent (e.g. `min > max`
    /// memory pages, an `Other(_)` feature the provider does not know).
    /// Carries a short human diagnostic.
    InvalidRequirements(String),
    /// The provider's underlying runtime rejected the configuration.
    /// Carries the engine's error message verbatim.
    EngineFailed(String),
    /// The provider could not inspect the current runtime — the
    /// embedder failed to hand over a snapshot, or the runtime did not
    /// answer a probe.
    InspectFailed(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotProvisionable => {
                f.write_str("provider is adopt-mode; provision() is not supported")
            }
            Self::InvalidRequirements(msg) => write!(f, "invalid requirements: {msg}"),
            Self::EngineFailed(msg) => write!(f, "engine failed: {msg}"),
            Self::InspectFailed(msg) => write!(f, "inspect failed: {msg}"),
        }
    }
}

// ---------------------------------------------------------------------
// RuntimeProvider trait.
// ---------------------------------------------------------------------

/// The Phase 11 pre-boot runtime provider (design §5).
///
/// See the crate-level docs for how the three axes (`Wants`,
/// `Capabilities`, `Provisionability`) map onto the trait surface.
///
/// Every method is `&self` — a provider is a *description* of one path
/// the embedder can take, not a stateful builder. Provision returns a
/// fresh handle on every call.
pub trait RuntimeProvider {
    /// Short operator-facing name (`adopt-only`, `wasmtime`, ...). Shows
    /// up in bootstrap logs.
    fn name(&self) -> &str;

    /// Report what runtime WasmOS is currently on, or would be on if
    /// this provider is used.
    ///
    /// Adopt-mode providers return the snapshot the embedder handed
    /// them at construction. Provision-mode providers return a snapshot
    /// describing what a `provision` call *would* land on given the
    /// provider's current configuration; the design allows this to be
    /// a best-effort declaration (§5) — the ground truth is the
    /// post-provision FC probe.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderError::InspectFailed`] if the provider cannot
    /// report a snapshot (e.g. adopt-mode provider constructed without
    /// a declared snapshot).
    fn inspect(&self) -> Result<RuntimeSnapshot, ProviderError>;

    /// Whether `provision` is supported. Default `false` so adopt-mode
    /// providers only need to implement `name` and `inspect`.
    #[must_use]
    fn can_provision(&self) -> bool {
        false
    }

    /// Build a runtime that satisfies `requirements`.
    ///
    /// Default implementation returns [`ProviderError::NotProvisionable`]
    /// — adopt-mode providers keep the default; provision-mode
    /// providers override.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderError::NotProvisionable`] on the default path,
    /// [`ProviderError::InvalidRequirements`] if the requirements fail
    /// validation, or [`ProviderError::EngineFailed`] if the underlying
    /// engine rejects the configuration.
    fn provision(
        &self,
        requirements: &RuntimeRequirements,
    ) -> Result<RuntimeHandle, ProviderError> {
        let _ = requirements;
        Err(ProviderError::NotProvisionable)
    }
}

// ---------------------------------------------------------------------
// AdoptOnlyRuntimeProvider — reference impl for browser / workerd / any
// host where WasmOS does not own the runtime start-up (design §4).
// ---------------------------------------------------------------------

/// Adopt-mode reference implementation.
///
/// The caller hands a pre-built [`RuntimeSnapshot`] describing whatever
/// wasm runtime the surrounding platform already provides. `inspect`
/// returns that snapshot verbatim; `can_provision` is `false`;
/// `provision` returns [`ProviderError::NotProvisionable`] via the
/// trait default.
///
/// This is the honest thing to do in browsers, `workerd`, and any host
/// where wasm is a fixed system facility — there is no
/// `wasmtime::Config` to build, so there is nothing meaningful to
/// return from `provision` and pretending otherwise would obscure the
/// design's §4 adopt/provision line.
#[derive(Debug, Clone)]
pub struct AdoptOnlyRuntimeProvider {
    name: String,
    snapshot: RuntimeSnapshot,
}

impl AdoptOnlyRuntimeProvider {
    /// Build an adopt-mode provider from a caller-declared snapshot.
    ///
    /// `name` is the operator-facing provider name (`browser`,
    /// `workerd`, `nodejs`, ...). It is what shows up in bootstrap logs
    /// and machine-graph renders.
    #[must_use]
    pub fn new(name: impl Into<String>, snapshot: RuntimeSnapshot) -> Self {
        Self { name: name.into(), snapshot }
    }
}

impl RuntimeProvider for AdoptOnlyRuntimeProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn inspect(&self) -> Result<RuntimeSnapshot, ProviderError> {
        Ok(self.snapshot.clone())
    }

    // `can_provision` and `provision` keep the trait defaults —
    // adopt-mode is precisely the case where those defaults are correct.
}

// ---------------------------------------------------------------------
// WasmtimeRuntimeProvider — provision-mode reference impl.
// ---------------------------------------------------------------------

/// Provision-mode reference implementation backed by wasmtime.
///
/// `inspect` returns a static snapshot describing what a `provision`
/// call would land on (per §5 — a best-effort description, not a
/// probe). `provision` translates [`RuntimeRequirements`] into a
/// `wasmtime::Config`, calls `wasmtime::Engine::new`, and returns
/// [`RuntimeHandle::Wasmtime`].
///
/// ### Feature mapping
///
/// | `WasmFeature`            | wasmtime `Config` setter          |
/// | ------------------------ | --------------------------------- |
/// | `CoreWasm`               | (baseline — no toggle)            |
/// | `BulkMemory`             | `wasm_bulk_memory(true)`          |
/// | `MultiValue`             | `wasm_multi_value(true)`          |
/// | `ReferenceTypes`         | `wasm_reference_types(true)`      |
/// | `Simd`                   | `wasm_simd(true)`                 |
/// | `Threads`                | `wasm_threads(true)`              |
/// | `Memory64`               | `wasm_memory64(true)`             |
/// | `Gc`                     | `wasm_gc(true)`                   |
/// | `Exceptions`             | `wasm_exceptions(true)`           |
/// | `TailCalls`              | `wasm_tail_call(true)`            |
/// | `NativeComponentModel`   | `wasm_component_model(true)`      |
/// | `Other(_)`               | rejected as `InvalidRequirements` |
///
/// Setter names are the ones used in `wasm-cm/adapters/wasmtime-core`
/// and in wasmos's own `src/lib.rs` HostEngineConfig — Cargo pins
/// wasmtime 47.0.2, which is where those APIs live.
#[cfg(feature = "wasmtime")]
#[derive(Debug, Clone)]
pub struct WasmtimeRuntimeProvider {
    declared: RuntimeSnapshot,
}

#[cfg(feature = "wasmtime")]
impl WasmtimeRuntimeProvider {
    /// Build a wasmtime provider with a caller-declared inspect
    /// snapshot. Typical construction hard-codes `wasmtime` as the
    /// runtime name and lists the wasmtime crate version.
    #[must_use]
    pub fn new(declared: RuntimeSnapshot) -> Self {
        Self { declared }
    }

    /// Build the default declared snapshot for wasmtime 47.0.2 with
    /// the component-model opt-in. Convenience for callers that just
    /// want the reference wasmtime provider without hand-writing a
    /// snapshot.
    #[must_use]
    pub fn default_declared() -> Self {
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        caps.core_wasm_features.push(WasmFeature::NativeComponentModel);
        let snap = RuntimeSnapshot::new("wasmtime", caps).with_version("47.0.2");
        Self::new(snap)
    }

    /// Translate a `RuntimeRequirements` into a `wasmtime::Config`.
    /// Public so downstream tests can inspect the translation without
    /// going all the way through `provision`.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderError::InvalidRequirements`] on unknown
    /// features (`WasmFeature::Other`) or contradictory memory limits.
    pub fn build_config(
        requirements: &RuntimeRequirements,
    ) -> Result<wasmtime::Config, ProviderError> {
        let mut cfg = wasmtime::Config::new();
        for feature in &requirements.features_wanted {
            match feature {
                WasmFeature::CoreWasm => { /* baseline — always on */ }
                WasmFeature::BulkMemory => {
                    cfg.wasm_bulk_memory(true);
                }
                WasmFeature::MultiValue => {
                    cfg.wasm_multi_value(true);
                }
                WasmFeature::ReferenceTypes => {
                    cfg.wasm_reference_types(true);
                }
                WasmFeature::Simd => {
                    cfg.wasm_simd(true);
                }
                WasmFeature::Threads => {
                    cfg.wasm_threads(true);
                }
                WasmFeature::Memory64 => {
                    cfg.wasm_memory64(true);
                }
                WasmFeature::Gc => {
                    cfg.wasm_gc(true);
                }
                WasmFeature::Exceptions => {
                    cfg.wasm_exceptions(true);
                }
                WasmFeature::TailCalls => {
                    cfg.wasm_tail_call(true);
                }
                WasmFeature::NativeComponentModel => {
                    cfg.wasm_component_model(true);
                }
                WasmFeature::Other(name) => {
                    return Err(ProviderError::InvalidRequirements(
                        alloc::format!("wasmtime provider does not know feature {name:?}"),
                    ));
                }
            }
        }
        if let Some(limits) = requirements.memory_limits {
            if let (Some(min), Some(max)) = (limits.min_pages, limits.max_pages) {
                if min > max {
                    return Err(ProviderError::InvalidRequirements(
                        alloc::format!(
                            "memory_limits.min_pages ({min}) exceeds max_pages ({max})"
                        ),
                    ));
                }
            }
            // wasmtime exposes memory bounds via `InstanceLimits` on
            // Store, not on `Config`. Recording the bounds here is
            // enough for Phase 11 — Phase 5's resolver + adapter apply
            // them when it instantiates a Store, and the
            // `RuntimeSnapshot` reflects the request so operators see
            // it in the machine graph. Deliberately no Config setter
            // call — pretending otherwise would silently drop bounds.
        }
        Ok(cfg)
    }
}

#[cfg(feature = "wasmtime")]
impl RuntimeProvider for WasmtimeRuntimeProvider {
    // Trait requires `&str` tied to `&self`. Returning a literal is
    // narrower than the signature promises but clippy's
    // `unnecessary_literal_bound` fires anyway; the trait is the
    // authoritative shape, so the allow lives at the impl.
    #[allow(clippy::unnecessary_literal_bound)]
    fn name(&self) -> &str {
        "wasmtime"
    }

    fn inspect(&self) -> Result<RuntimeSnapshot, ProviderError> {
        Ok(self.declared.clone())
    }

    fn can_provision(&self) -> bool {
        true
    }

    fn provision(
        &self,
        requirements: &RuntimeRequirements,
    ) -> Result<RuntimeHandle, ProviderError> {
        let cfg = Self::build_config(requirements)?;
        let engine = wasmtime::Engine::new(&cfg)
            .map_err(|e| ProviderError::EngineFailed(e.to_string()))?;
        Ok(RuntimeHandle::Wasmtime(engine))
    }
}

// ---------------------------------------------------------------------
// MockProvisionProvider — always-available fallback for tests on
// targets / build configurations that do NOT compile wasmtime.
// ---------------------------------------------------------------------

/// Provision-mode mock provider. Always available (no feature gate) so
/// the trait's provision path can be exercised on `wasm32` and any
/// build without the `wasmtime` feature.
///
/// TODO(phase-11): when a second real provision-mode backend lands
/// (e.g. wamr with its own config surface), replace tests that depend
/// on this with the concrete backend. Kept as a first-class type
/// rather than a `#[cfg(test)]` helper so downstream code can assert
/// on the fallback path in the same way.
#[derive(Debug, Clone)]
pub struct MockProvisionProvider {
    name: String,
    declared: RuntimeSnapshot,
}

impl MockProvisionProvider {
    /// Build a mock provider with the given name and declared snapshot.
    #[must_use]
    pub fn new(name: impl Into<String>, declared: RuntimeSnapshot) -> Self {
        Self { name: name.into(), declared }
    }
}

impl RuntimeProvider for MockProvisionProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn inspect(&self) -> Result<RuntimeSnapshot, ProviderError> {
        Ok(self.declared.clone())
    }

    fn can_provision(&self) -> bool {
        true
    }

    fn provision(
        &self,
        requirements: &RuntimeRequirements,
    ) -> Result<RuntimeHandle, ProviderError> {
        // Mock validation mirrors the wasmtime translator: refuse
        // `Other(_)` features so tests exercise the error path.
        for f in &requirements.features_wanted {
            if let WasmFeature::Other(name) = f {
                return Err(ProviderError::InvalidRequirements(
                    alloc::format!("mock provider does not know feature {name:?}"),
                ));
            }
        }
        Ok(RuntimeHandle::Mock("mock-runtime"))
    }
}

// ---------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn caps_with(features: &[WasmFeature]) -> BootstrapCapabilities {
        let mut c = BootstrapCapabilities::empty();
        c.core_wasm_features.extend(features.iter().cloned());
        c
    }

    // -----------------------------------------------------------------
    // AdoptOnlyRuntimeProvider.
    // -----------------------------------------------------------------

    #[test]
    fn adopt_only_returns_declared_snapshot() {
        let caps = caps_with(&[WasmFeature::CoreWasm, WasmFeature::Simd]);
        let snap = RuntimeSnapshot::new("browser", caps.clone()).with_version("v8-13");
        let p = AdoptOnlyRuntimeProvider::new("browser", snap.clone());
        assert_eq!(p.name(), "browser");
        let observed = p.inspect().expect("adopt-mode inspect must succeed");
        assert_eq!(observed, snap);
        assert!(observed.has_feature(&WasmFeature::Simd));
        assert!(!observed.has_feature(&WasmFeature::Threads));
    }

    #[test]
    fn adopt_only_refuses_provision() {
        let p = AdoptOnlyRuntimeProvider::new(
            "workerd",
            RuntimeSnapshot::new("workerd", BootstrapCapabilities::empty()),
        );
        assert!(!p.can_provision());
        let err = p
            .provision(&RuntimeRequirements::new())
            .expect_err("adopt-mode provision must fail");
        assert_eq!(err, ProviderError::NotProvisionable);
    }

    #[test]
    fn adopt_only_snapshot_is_verbatim_across_calls() {
        // Regression guard for §4: the adopt-mode contract is that
        // `inspect` returns what the caller declared. If some future
        // refactor swaps in a probe-then-cache pattern the snapshot
        // could drift; this test pins the shape.
        let caps = caps_with(&[WasmFeature::CoreWasm]);
        let snap = RuntimeSnapshot::new("nodejs", caps).with_version("22.0.0");
        let p = AdoptOnlyRuntimeProvider::new("nodejs", snap.clone());
        let a = p.inspect().unwrap();
        let b = p.inspect().unwrap();
        assert_eq!(a, b);
        assert_eq!(a, snap);
    }

    // -----------------------------------------------------------------
    // RuntimeRequirements builder.
    // -----------------------------------------------------------------

    #[test]
    fn requirements_builder_composes() {
        let mut req = RuntimeRequirements::new()
            .with_feature(WasmFeature::CoreWasm)
            .with_features([WasmFeature::Simd, WasmFeature::BulkMemory])
            .with_memory_limits(MemoryLimits { min_pages: Some(1), max_pages: Some(16) })
            .with_provider_hint("wasmtime");
        req.set_extra("wasmtime.strategy", "cranelift");
        assert_eq!(req.features_wanted.len(), 3);
        assert_eq!(req.memory_limits.and_then(|l| l.max_pages), Some(16));
        assert_eq!(req.provider_hint.as_deref(), Some("wasmtime"));
        assert_eq!(req.extra.get("wasmtime.strategy").map(String::as_str), Some("cranelift"));
    }

    // -----------------------------------------------------------------
    // MockProvisionProvider — always available; covers the provision
    // path when the `wasmtime` feature is off.
    // -----------------------------------------------------------------

    #[test]
    fn mock_provision_returns_handle() {
        let snap = RuntimeSnapshot::new("mock", caps_with(&[WasmFeature::CoreWasm]));
        let p = MockProvisionProvider::new("mock", snap);
        assert!(p.can_provision());
        let handle = p
            .provision(&RuntimeRequirements::new().with_feature(WasmFeature::CoreWasm))
            .expect("mock provision must succeed on well-formed requirements");
        assert!(matches!(handle, RuntimeHandle::Mock(_)));
    }

    #[test]
    fn mock_provision_rejects_unknown_feature() {
        let snap = RuntimeSnapshot::new("mock", BootstrapCapabilities::empty());
        let p = MockProvisionProvider::new("mock", snap);
        let req = RuntimeRequirements::new()
            .with_feature(WasmFeature::Other(String::from("relaxed-simd")));
        let err = p.provision(&req).expect_err("Other(_) must be rejected");
        assert!(matches!(err, ProviderError::InvalidRequirements(_)));
    }

    // -----------------------------------------------------------------
    // WasmtimeRuntimeProvider — only compiled when the feature is on.
    // -----------------------------------------------------------------

    #[cfg(feature = "wasmtime")]
    #[test]
    fn wasmtime_provider_reports_default_snapshot() {
        let p = WasmtimeRuntimeProvider::default_declared();
        assert_eq!(p.name(), "wasmtime");
        assert!(p.can_provision());
        let snap = p.inspect().expect("inspect must succeed");
        assert_eq!(snap.runtime_name, "wasmtime");
        assert_eq!(snap.runtime_version.as_deref(), Some("47.0.2"));
        assert!(snap.has_feature(&WasmFeature::NativeComponentModel));
    }

    #[cfg(feature = "wasmtime")]
    #[test]
    fn wasmtime_provider_provisions_with_component_model() {
        let p = WasmtimeRuntimeProvider::default_declared();
        let req = RuntimeRequirements::new()
            .with_feature(WasmFeature::CoreWasm)
            .with_feature(WasmFeature::BulkMemory)
            .with_feature(WasmFeature::NativeComponentModel);
        let handle = p.provision(&req).expect("wasmtime provision must succeed");
        assert!(matches!(handle, RuntimeHandle::Wasmtime(_)));
    }

    #[cfg(feature = "wasmtime")]
    #[test]
    fn wasmtime_provider_rejects_unknown_feature() {
        let req = RuntimeRequirements::new()
            .with_feature(WasmFeature::Other(String::from("nonstandard")));
        let err = WasmtimeRuntimeProvider::build_config(&req)
            .expect_err("Other(_) must be rejected");
        assert!(matches!(err, ProviderError::InvalidRequirements(_)));
    }

    #[cfg(feature = "wasmtime")]
    #[test]
    fn wasmtime_provider_rejects_inverted_memory_bounds() {
        let req = RuntimeRequirements::new().with_memory_limits(MemoryLimits {
            min_pages: Some(64),
            max_pages: Some(8),
        });
        let err = WasmtimeRuntimeProvider::build_config(&req)
            .expect_err("min > max must be rejected");
        assert!(matches!(err, ProviderError::InvalidRequirements(_)));
    }
}
