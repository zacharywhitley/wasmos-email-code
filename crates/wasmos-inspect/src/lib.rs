//! `wasmos-inspect` — Phase 10 of the `WasmOS` bootstrap subsystem
//! (ADR-0006 §23-§24, §31 Phase 10).
//!
//! ## Purpose
//!
//! This crate is the *operator-facing* introspection surface. It answers
//! design §34's third invariant — "`WasmOS` must be able to explain how
//! the machine it discovered became the system it is currently running"
//! — by exposing every non-trivial resolution decision as a structured
//! value that operator UX can walk.
//!
//! Two things live here:
//!
//! * [`Inspect`] — a Rust-side implementation of the `host:inspect@0.1.0`
//!   WIT interface (`wit/host-inspect.wit`). It takes references to the
//!   Phase-4 [`ProviderRegistry`] and the Phase-6 [`GraphSet`] plus a
//!   Phase-2 [`MachineGraph`] and returns WIT-shape values (
//!   [`WitMachineGraph`], [`WitSystemGraph`], [`WitCapability`],
//!   [`WitProvider`], [`WitResolutionExplanation`]).
//! * The [`render`] module — the design §24 operator-UX renderers
//!   (`wasmos inspect`, `wasmos capabilities`, `wasmos explain`). They
//!   consume the WIT-shape values, not the underlying Rust types, so
//!   the operator UX renders identically whether it read from an
//!   in-process [`Inspect`] or from a full CM instantiation of
//!   `host:inspect`.
//!
//! ## Why not a component this round
//!
//! Per the Phase-10 scope agreement in the task spec, this crate is a
//! plain `rlib` that exposes both the WIT-shape values (via mirror
//! types) and a direct Rust surface for host-side callers. A follow-on
//! phase can layer a `wit-bindgen`-generated host trait on top; the
//! type shapes here are the ones that trait will consume.
//!
//! ## WIT-vs-Rust shape mismatches
//!
//! * `wasmos_capability::ProviderTrust` is a `u32` bitset. WIT has no
//!   first-class bitset; [`WitTrustProperties`] exposes it as a record
//!   with one `bool` per property (see the shape note on the WIT type).
//! * `BTreeMap<String, String>` is exposed as
//!   `Vec<(String, String)>` sorted by key. Ordering matches
//!   `BTreeMap::iter()` (i.e. lexicographic on the key) so operator
//!   output is deterministic across runs.
//! * `wasmos_graph::SystemNodeKind` / `SystemNode` / `SystemEdge` are
//!   Phase-6 shells not yet promoted into the WIT surface (their
//!   `TODO(Phase-6.10)` marker originally named Phase 10 as the
//!   populator). This crate provides the concrete `WitSystemNode` shape
//!   the WIT references; the Phase-6 shells stay in place for internal
//!   graph arithmetic that hasn't yet flowed into the WIT surface.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use wasmos_capability::{
    Capability, CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderRegistry,
    ProviderTrust, RequirementClass, TrustProperty,
};
use wasmos_graph::{
    Divergence, DivergenceKind, GraphSet, NodeId, NodeState, ResolutionExplanation, ResolvedGraph,
    ResolvedNode, RunningGraph, RunningNode, SystemEdge, SystemEdgeKind, SystemNode,
    SystemNodeKind,
};
use wasmos_machine::{MachineGraph, WasmFeature};

// ADR-014 Phase-8 (WasmOS integration) — the resolved Component-Model
// provider is a first-class introspectable fact. The upstream
// `ProviderInfo` / `ProviderKind` from `wasmcm-runtime-api` are
// consumed privately here; operator UX code sees the crate's own
// `Wit*` mirror types (`WitComponentModelSelection`,
// `WitCmProviderKind`), keeping the wasm-cm workspace out of this
// crate's public surface.
use wasmcm_runtime_api::{ProviderInfo as CmProviderInfo, ProviderKind as CmProviderKind};

// =====================================================================
// WIT-shape mirror types
//
// One `Wit*` type per record / variant in `wit/host-inspect.wit`. The
// mirror is by hand so this crate does not have to add a wit-bindgen
// dep for the "produce the shape, not the CM binding" scope of Phase
// 10. When Phase 11+ layers a real wit-bindgen host, these types map
// straight through — same field order, same enum casing.
// =====================================================================

/// Mirror of `host:inspect/system.wasm-feature`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WitWasmFeature {
    /// core-wasm 1.0 baseline.
    CoreWasm,
    /// bulk-memory operations.
    BulkMemory,
    /// multi-value results.
    MultiValue,
    /// reference-types.
    ReferenceTypes,
    /// SIMD.
    Simd,
    /// threads / shared memory.
    Threads,
    /// memory64.
    Memory64,
    /// GC.
    Gc,
    /// exceptions.
    Exceptions,
    /// tail-calls.
    TailCalls,
    /// native runtime CM support.
    NativeComponentModel,
    /// vendor / forward-compat.
    Other(String),
}

impl From<&WasmFeature> for WitWasmFeature {
    fn from(f: &WasmFeature) -> Self {
        match f {
            WasmFeature::CoreWasm => Self::CoreWasm,
            WasmFeature::BulkMemory => Self::BulkMemory,
            WasmFeature::MultiValue => Self::MultiValue,
            WasmFeature::ReferenceTypes => Self::ReferenceTypes,
            WasmFeature::Simd => Self::Simd,
            WasmFeature::Threads => Self::Threads,
            WasmFeature::Memory64 => Self::Memory64,
            WasmFeature::Gc => Self::Gc,
            WasmFeature::Exceptions => Self::Exceptions,
            WasmFeature::TailCalls => Self::TailCalls,
            WasmFeature::NativeComponentModel => Self::NativeComponentModel,
            WasmFeature::Other(name) => Self::Other(name.clone()),
        }
    }
}

/// Mirror of `host:inspect/system.machine-graph`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitMachineGraph {
    /// Runtime label.
    pub runtime_name: String,
    /// Optional runtime version tag.
    pub runtime_version: Option<String>,
    /// Features the runtime reports present.
    pub features_present: Vec<WitWasmFeature>,
    /// Features the runtime reports absent.
    pub features_absent: Vec<WitWasmFeature>,
    /// Host-supplied facilities.
    pub host_features: Vec<String>,
    /// Native / WIT interfaces the host promises.
    pub native_interfaces: Vec<String>,
    /// Constraints the resolver must respect.
    pub constraints: Vec<String>,
    /// Whether the runtime advertised native Component Model support.
    pub component_model_native: bool,
}

impl From<&MachineGraph> for WitMachineGraph {
    fn from(g: &MachineGraph) -> Self {
        Self {
            runtime_name: g.runtime_name.clone(),
            runtime_version: g.runtime_version.clone(),
            features_present: g
                .features_present
                .iter()
                .map(WitWasmFeature::from)
                .collect(),
            features_absent: g.features_absent.iter().map(WitWasmFeature::from).collect(),
            host_features: g.host_features.clone(),
            native_interfaces: g.native_interfaces.clone(),
            constraints: g.constraints.clone(),
            component_model_native: g.component_model_native,
        }
    }
}

/// Mirror of `host:inspect/system.provider-provenance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitProviderProvenance {
    /// host-native
    HostNative,
    /// runtime-native
    RuntimeNative,
    /// hardware-backed
    HardwareBacked,
    /// host-interface
    HostInterface,
    /// provisioned
    Provisioned,
    /// wasmos-service
    WasmosService,
    /// synthesized
    Synthesized,
    /// software-fallback
    SoftwareFallback,
}

impl From<ProviderProvenance> for WitProviderProvenance {
    fn from(p: ProviderProvenance) -> Self {
        match p {
            ProviderProvenance::HostNative => Self::HostNative,
            ProviderProvenance::RuntimeNative => Self::RuntimeNative,
            ProviderProvenance::HardwareBacked => Self::HardwareBacked,
            ProviderProvenance::HostInterface => Self::HostInterface,
            ProviderProvenance::Provisioned => Self::Provisioned,
            ProviderProvenance::WasmosService => Self::WasmosService,
            ProviderProvenance::Synthesized => Self::Synthesized,
            ProviderProvenance::SoftwareFallback => Self::SoftwareFallback,
        }
    }
}

impl WitProviderProvenance {
    /// Rendered form matching `wasmos_capability::ProviderProvenance`'s
    /// Display impl — kebab-case. Kept as a method rather than a
    /// separate `Display` so the WIT variant's underlying case (which
    /// is what an operator sees) stays under one function.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HostNative => "host-native",
            Self::RuntimeNative => "runtime-native",
            Self::HardwareBacked => "hardware-backed",
            Self::HostInterface => "host-interface",
            Self::Provisioned => "provisioned",
            Self::WasmosService => "wasmos-service",
            Self::Synthesized => "synthesized",
            Self::SoftwareFallback => "software-fallback",
        }
    }
}

/// Mirror of `host:inspect/system.trust-properties`.
///
/// Shape note (see WIT): `wasmos_capability::ProviderTrust` is a `u32`
/// bitset, but WIT has no bitset primitive. A record of bools is the
/// closest idiom and reads cleanly in JSON.
///
/// `clippy::struct_excessive_bools` is silenced here on purpose — the
/// bool-per-property shape *is* the WIT contract; refactoring to a
/// state machine would drift from the interface.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WitTrustProperties {
    /// hardware-backed
    pub hardware_backed: bool,
    /// extractable-key
    pub extractable_key: bool,
    /// non-extractable-key
    pub non_extractable_key: bool,
    /// attestable
    pub attestable: bool,
    /// persistent
    pub persistent: bool,
    /// ephemeral
    pub ephemeral: bool,
    /// software-backed
    pub software_backed: bool,
}

impl From<ProviderTrust> for WitTrustProperties {
    fn from(t: ProviderTrust) -> Self {
        Self {
            hardware_backed: t.contains(TrustProperty::HardwareBacked),
            extractable_key: t.contains(TrustProperty::ExtractableKey),
            non_extractable_key: t.contains(TrustProperty::NonExtractableKey),
            attestable: t.contains(TrustProperty::Attestable),
            persistent: t.contains(TrustProperty::Persistent),
            ephemeral: t.contains(TrustProperty::Ephemeral),
            software_backed: t.contains(TrustProperty::SoftwareBacked),
        }
    }
}

impl WitTrustProperties {
    /// True iff no properties are set. Used by the `render` helpers so a
    /// provider with `ProviderTrust::empty()` prints without a `trust:`
    /// line.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        !(self.hardware_backed
            || self.extractable_key
            || self.non_extractable_key
            || self.attestable
            || self.persistent
            || self.ephemeral
            || self.software_backed)
    }

    /// Comma-joined list of active property names in WIT casing. Empty
    /// string when `self.is_empty()`. Used by `render::render_provider`
    /// and by tests that assert on trust output.
    #[must_use]
    pub fn describe(self) -> String {
        let mut parts: Vec<&'static str> = Vec::new();
        if self.hardware_backed {
            parts.push("hardware-backed");
        }
        if self.extractable_key {
            parts.push("extractable-key");
        }
        if self.non_extractable_key {
            parts.push("non-extractable-key");
        }
        if self.attestable {
            parts.push("attestable");
        }
        if self.persistent {
            parts.push("persistent");
        }
        if self.ephemeral {
            parts.push("ephemeral");
        }
        if self.software_backed {
            parts.push("software-backed");
        }
        parts.join(",")
    }
}

/// Mirror of `host:inspect/system.requirement-class`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitRequirementClass {
    /// required
    Required,
    /// preferred
    Preferred,
    /// optional
    Optional,
    /// forbidden
    Forbidden,
}

impl From<RequirementClass> for WitRequirementClass {
    fn from(c: RequirementClass) -> Self {
        match c {
            RequirementClass::Required => Self::Required,
            RequirementClass::Preferred => Self::Preferred,
            RequirementClass::Optional => Self::Optional,
            RequirementClass::Forbidden => Self::Forbidden,
        }
    }
}

impl WitRequirementClass {
    /// Rendered form matching the WIT variant casing.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Preferred => "preferred",
            Self::Optional => "optional",
            Self::Forbidden => "forbidden",
        }
    }
}

/// Mirror of `host:inspect/system.node-state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitNodeState {
    /// healthy
    Healthy,
    /// degraded
    Degraded,
    /// failed
    Failed,
    /// replaced
    Replaced,
    /// absent
    Absent,
}

impl From<NodeState> for WitNodeState {
    fn from(s: NodeState) -> Self {
        match s {
            NodeState::Healthy => Self::Healthy,
            NodeState::Degraded => Self::Degraded,
            NodeState::Failed => Self::Failed,
            NodeState::Replaced => Self::Replaced,
            NodeState::Absent => Self::Absent,
        }
    }
}

impl WitNodeState {
    /// Rendered form matching the WIT variant casing.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
            Self::Replaced => "replaced",
            Self::Absent => "absent",
        }
    }
}

// ---------------------------------------------------------------------
// WitComponentModelSelection — ADR-014 Phase-8 introspectable mirror
// of the wasmcm-selector `ProviderInfo` a wasmos boot resolved.
// ---------------------------------------------------------------------

/// Mirror of the ADR-014 `ProviderInfo` for the resolved
/// Component-Model provider (Phase-8 `WasmOS` integration). WIT
/// counterpart: `host:inspect/system.component-model-selection`.
///
/// One instance per running wasmos, populated when the Phase-8
/// [`wasmos-cm-selector`](../../wasmos_cm_selector/index.html) hook
/// chooses a provider. `None` on the [`Inspect`] surface means no
/// provider was picked (either the operator did not request
/// `component-model` or the boot has not reached Phase-8 yet).
///
/// # Selector view vs. resolver view — which one wins at instantiation
///
/// Held on [`Inspect`] alongside — not inside — the graph views:
/// the resolved graph carries a `Provider` node representing the
/// *registry* view (which `wasmos-cm-provider` populated back in
/// Phase 4 with names like `wasmcm-runtime-guest` or
/// `native-cm-<engine>`), whereas this record carries the *selector*
/// view (what `wasmcm-selector::select` returned at Phase 8 with
/// names like `wasmtime-native` / `wasmtime-core`). The two use
/// different naming vocabularies and are deliberately independent —
/// the ADR-014 "Provider selection" invariant ("Whichever provider
/// was selected MUST be observable via runtime introspection")
/// applies to the selector output, which is separate from the
/// resolver's rank-pass output.
///
/// **The selector view is the one that actually runs.**
/// `SelectionResult` wraps a live `ComponentRuntime` implementation
/// (e.g. `WasmtimeNativeComponentRuntime`, holding an owned
/// `wasmtime::Engine`); the resolved-graph `Provider` node is
/// metadata (id, provenance, trust, configuration) with no runtime
/// behind it. `wasmos-init::run_bootstrap` invokes the selector
/// after the resolver purely on the presence of a `component-model`
/// capability in the resolved graph — the specific provider id the
/// resolver bound does not steer the selector. Downstream (handoff,
/// operator UX) reads instantiation-relevant behavior from this
/// selector view; the resolver view is a plan/dossier for policy
/// and audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitComponentModelSelection {
    /// Stable identifier for the selected provider (e.g.
    /// `wasmtime-native` or `wasmtime-core`). Matches
    /// [`CmProviderInfo::name`].
    pub name: String,
    /// Which ADR-014 provider class the selection belongs to.
    pub kind: WitCmProviderKind,
    /// For portable providers, the Core-Wasm engine underneath
    /// (`wasmtime`, `wamr`, `browser`). `None` for native providers.
    pub core_runtime: Option<String>,
    /// `(major, minor, patch)` version of the
    /// `wit/core-engine.wit` peer that the selected provider was
    /// built against — surfaced verbatim from ADR-014's provider
    /// descriptor.
    pub wit_version: (u16, u16, u16),
}

/// Mirror of `wasmcm-runtime-api::ProviderKind` (a WIT variant
/// equivalent for the two classes ADR-014's "Provider taxonomy"
/// subsection defines). WIT counterpart:
/// `host:inspect/system.cm-provider-kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitCmProviderKind {
    /// Delegates to a runtime's native Component Model
    /// implementation.
    Native,
    /// WasmCM's own Component Model implementation over a
    /// Core-Wasm HAL.
    Portable,
}

impl From<CmProviderKind> for WitCmProviderKind {
    fn from(k: CmProviderKind) -> Self {
        match k {
            CmProviderKind::Native => Self::Native,
            CmProviderKind::Portable => Self::Portable,
        }
    }
}

impl WitCmProviderKind {
    /// Operator-facing kebab-case rendering — matches the ADR-014
    /// Phase-8 render form used by `wasmos-cm-selector`'s standalone
    /// helper and by [`render::render_component_model_selection`].
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Portable => "portable",
        }
    }
}

impl From<&CmProviderInfo> for WitComponentModelSelection {
    fn from(info: &CmProviderInfo) -> Self {
        Self {
            name: info.name.to_string(),
            kind: info.kind.into(),
            core_runtime: info.core_runtime.map(ToString::to_string),
            wit_version: info.wit_version,
        }
    }
}

/// Mirror of `host:inspect/system.capability`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitCapability {
    /// Namespaced capability id.
    pub id: String,
    /// Free-form version tag.
    pub version: Option<String>,
    /// Human-readable summary.
    pub summary: Option<String>,
    /// Taxonomy tags.
    pub tags: Vec<String>,
}

impl From<&Capability> for WitCapability {
    fn from(c: &Capability) -> Self {
        Self {
            id: c.id.as_str().to_string(),
            version: c.version.clone(),
            summary: c.summary.clone(),
            tags: c.tags.clone(),
        }
    }
}

/// Convert `BTreeMap<String,String>` → sorted `Vec<(String,String)>`
/// so the WIT `list<tuple<string,string>>` shape is stable across runs.
fn config_to_wit(m: &BTreeMap<String, String>) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = m.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    // BTreeMap already iterates in key order, but we double-check by
    // sorting: any future move to a HashMap doesn't silently regress
    // determinism.
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// Mirror of `host:inspect/system.provider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitProvider {
    /// Stable provider id.
    pub id: String,
    /// The capability this provider claims.
    pub capability: String,
    /// Where the provider came from.
    pub provenance: WitProviderProvenance,
    /// Trust properties the provider claims.
    pub trust: WitTrustProperties,
    /// Capabilities this provider needs to function.
    pub requires: Vec<String>,
    /// Capabilities this provider can take advantage of but doesn't need.
    pub optional_requires: Vec<String>,
    /// Every capability this provider satisfies.
    pub provides: Vec<String>,
    /// Free-form version tag.
    pub version: Option<String>,
    /// Configuration `(key, value)` pairs, sorted by key.
    pub configuration: Vec<(String, String)>,
}

impl From<&Provider> for WitProvider {
    fn from(p: &Provider) -> Self {
        Self {
            id: p.id.as_str().to_string(),
            capability: p.capability.as_str().to_string(),
            provenance: p.provenance.into(),
            trust: p.trust.into(),
            requires: p.requires.iter().map(|c| c.as_str().to_string()).collect(),
            optional_requires: p
                .optional_requires
                .iter()
                .map(|c| c.as_str().to_string())
                .collect(),
            provides: p.provides.iter().map(|c| c.as_str().to_string()).collect(),
            version: p.version.clone(),
            configuration: config_to_wit(&p.configuration),
        }
    }
}

/// Mirror of `host:inspect/system.rejected-candidate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitRejectedCandidate {
    /// The provider that lost.
    pub provider: String,
    /// The reason it lost.
    pub reason: String,
}

/// Mirror of `host:inspect/system.resolution-explanation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitResolutionExplanation {
    /// The capability under consideration.
    pub capability: String,
    /// The class the requester used.
    pub requested_class: WitRequirementClass,
    /// The provider ultimately selected, if any.
    pub selected_provider: Option<String>,
    /// Free-form prose explanation.
    pub reason: String,
    /// Providers that were considered and rejected.
    pub rejected_candidates: Vec<WitRejectedCandidate>,
}

impl From<&ResolutionExplanation> for WitResolutionExplanation {
    fn from(e: &ResolutionExplanation) -> Self {
        Self {
            capability: e.capability.as_str().to_string(),
            requested_class: e.requested_class.into(),
            selected_provider: e.selected_provider.as_ref().map(|p| p.as_str().to_string()),
            reason: e.reason.clone(),
            rejected_candidates: e
                .rejected_candidates
                .iter()
                .map(|(p, r)| WitRejectedCandidate {
                    provider: p.as_str().to_string(),
                    reason: r.clone(),
                })
                .collect(),
        }
    }
}

/// Mirror of `host:inspect/system.system-node`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitSystemNode {
    /// Stable node id (deterministic per Phase 6; richer in Phase 9+).
    pub id: String,
    /// The capability this node satisfies.
    pub capability: String,
    /// The provider currently bound to this node, if any.
    pub provider: Option<String>,
    /// Provenance of the bound provider.
    pub provenance: Option<WitProviderProvenance>,
    /// Trust set of the bound provider.
    pub trust: Option<WitTrustProperties>,
    /// Lifecycle state (`Absent` in `desired` / `resolved` snapshots).
    pub state: WitNodeState,
    /// Human-readable selection reason, if known.
    pub selection_reason: Option<String>,
    /// Structured explanation, if the resolver produced one.
    pub explanation: Option<WitResolutionExplanation>,
    /// Provider configuration in force, if any.
    pub configuration: Vec<(String, String)>,
}

/// Mirror of `host:inspect/system.divergence-kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitDivergenceKind {
    /// missing
    Missing,
    /// unexpected
    Unexpected,
    /// provider-mismatch
    ProviderMismatch,
    /// unhealthy
    Unhealthy,
}

impl From<DivergenceKind> for WitDivergenceKind {
    fn from(k: DivergenceKind) -> Self {
        match k {
            DivergenceKind::Missing => Self::Missing,
            DivergenceKind::Unexpected => Self::Unexpected,
            DivergenceKind::ProviderMismatch => Self::ProviderMismatch,
            DivergenceKind::Unhealthy => Self::Unhealthy,
        }
    }
}

impl WitDivergenceKind {
    /// Rendered form matching the WIT variant casing.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Unexpected => "unexpected",
            Self::ProviderMismatch => "provider-mismatch",
            Self::Unhealthy => "unhealthy",
        }
    }
}

/// Mirror of `host:inspect/system.divergence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitDivergence {
    /// The capability the mismatch attaches to.
    pub capability: String,
    /// Categorical kind.
    pub kind: WitDivergenceKind,
    /// Human-readable detail.
    pub detail: String,
}

impl From<&Divergence> for WitDivergence {
    fn from(d: &Divergence) -> Self {
        Self {
            capability: d.capability.as_str().to_string(),
            kind: d.kind.into(),
            detail: d.detail.clone(),
        }
    }
}

/// Mirror of `host:inspect/system.graph-node-kind`.
///
/// Mirrors `wasmos_graph::SystemNodeKind`. Every variant maps 1:1 with
/// no lossy carrying — new variants must land on both sides together
/// (the compile-time proof at the bottom of this file catches drift).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitGraphNodeKind {
    /// A machine-graph axis (feature, host interface, constraint).
    MachineAxis,
    /// A declared capability.
    Capability,
    /// A registered provider.
    Provider,
    /// A running node from the [`RunningGraph`].
    RunningInstance,
    /// A component loaded dynamically post-handoff.
    Component,
    /// The successor node after a component was replaced.
    ReplacedInstance,
}

impl From<SystemNodeKind> for WitGraphNodeKind {
    fn from(k: SystemNodeKind) -> Self {
        match k {
            SystemNodeKind::MachineAxis => Self::MachineAxis,
            SystemNodeKind::Capability => Self::Capability,
            SystemNodeKind::Provider => Self::Provider,
            SystemNodeKind::RunningInstance => Self::RunningInstance,
            SystemNodeKind::Component => Self::Component,
            SystemNodeKind::ReplacedInstance => Self::ReplacedInstance,
        }
    }
}

impl WitGraphNodeKind {
    /// Rendered form matching the WIT variant casing.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MachineAxis => "machine-axis",
            Self::Capability => "capability",
            Self::Provider => "provider",
            Self::RunningInstance => "running-instance",
            Self::Component => "component",
            Self::ReplacedInstance => "replaced-instance",
        }
    }
}

/// Mirror of `host:inspect/system.graph-node`.
///
/// The Phase-6.10 arbitrary-system-graph companion node — projected from
/// `wasmos_graph::SystemNode`. The `attributes` list preserves the
/// populator's insertion order verbatim so operator UX reads what the
/// recorder wrote (a `Vec<(String, String)>` on the Rust side, which is
/// already deterministic; no sort applied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitGraphNode {
    /// Stable node id (same shape as `WitSystemNode::id`).
    pub id: String,
    /// Categorical kind.
    pub kind: WitGraphNodeKind,
    /// Free-form label supplied by the recorder.
    pub label: String,
    /// Attribute bag in insertion order.
    pub attributes: Vec<(String, String)>,
}

impl From<&SystemNode> for WitGraphNode {
    fn from(n: &SystemNode) -> Self {
        Self {
            id: n.id.as_str().to_string(),
            kind: n.kind.into(),
            label: n.label.clone(),
            attributes: n.attributes.clone(),
        }
    }
}

/// Mirror of `host:inspect/system.graph-edge-kind`.
///
/// Mirrors `wasmos_graph::SystemEdgeKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitGraphEdgeKind {
    /// `from` provides `to` — provider → capability.
    Provides,
    /// `from` requires `to` — provider → capability dependency.
    Requires,
    /// `from` instantiates `to` — parent-component → child-component.
    Instantiates,
    /// `from` diverges from `to` — post-handoff running node → the
    /// resolver's original binding.
    DivergesFrom,
    /// `from` replaces `to` — successor → predecessor after a
    /// component swap.
    Replaces,
    /// `from` granted a capability at `to` — granter → grantee. The
    /// capability id is stashed on `attributes["capability"]`.
    CapabilityGrant,
}

impl From<SystemEdgeKind> for WitGraphEdgeKind {
    fn from(k: SystemEdgeKind) -> Self {
        match k {
            SystemEdgeKind::Provides => Self::Provides,
            SystemEdgeKind::Requires => Self::Requires,
            SystemEdgeKind::Instantiates => Self::Instantiates,
            SystemEdgeKind::DivergesFrom => Self::DivergesFrom,
            SystemEdgeKind::Replaces => Self::Replaces,
            SystemEdgeKind::CapabilityGrant => Self::CapabilityGrant,
        }
    }
}

impl WitGraphEdgeKind {
    /// Rendered form matching the WIT variant casing.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provides => "provides",
            Self::Requires => "requires",
            Self::Instantiates => "instantiates",
            Self::DivergesFrom => "diverges-from",
            Self::Replaces => "replaces",
            Self::CapabilityGrant => "capability-grant",
        }
    }
}

/// Mirror of `host:inspect/system.graph-edge`.
///
/// Direction is source (`from`) → target (`to`). For a `Replaces` edge
/// that means successor → predecessor per the Phase-6.10
/// `record_component_replaced` semantics; for a `CapabilityGrant` edge
/// that means granter → grantee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitGraphEdge {
    /// Source node id.
    pub from: String,
    /// Target node id.
    pub to: String,
    /// Categorical kind.
    pub kind: WitGraphEdgeKind,
    /// Free-form label supplied by the recorder.
    pub label: String,
    /// Attribute bag in insertion order.
    pub attributes: Vec<(String, String)>,
}

impl From<&SystemEdge> for WitGraphEdge {
    fn from(e: &SystemEdge) -> Self {
        Self {
            from: e.from.as_str().to_string(),
            to: e.to.as_str().to_string(),
            kind: e.kind.into(),
            label: e.label.clone(),
            attributes: e.attributes.clone(),
        }
    }
}

/// Mirror of `host:inspect/system.system-graph`.
///
/// One record shape carries the three graph views (desired, resolved,
/// running). Constructors below pick the right node population and
/// divergence set for each. `system_nodes` and `system_edges` are the
/// Phase-6.10 arbitrary-system-graph companion — populated on the
/// `running-graph` view from the `record_component_*` /
/// `record_capability_grant` populators; empty on `desired-graph` /
/// `resolved-graph` because those populators only run post-handoff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WitSystemGraph {
    /// One entry per requirement (desired) or per bound capability
    /// (resolved / running).
    pub nodes: Vec<WitSystemNode>,
    /// Only populated on the running view — see `Inspect::running_graph`.
    pub divergence: Vec<WitDivergence>,
    /// Arbitrary-graph nodes recorded by the Phase-6.10 populators
    /// (`record_component_loaded`, `record_component_replaced`,
    /// `record_component_failed`). Empty on `desired` / `resolved`.
    pub system_nodes: Vec<WitGraphNode>,
    /// Arbitrary-graph edges recorded by the Phase-6.10 populators
    /// (`record_component_replaced` for `Replaces` edges,
    /// `record_capability_grant` for `CapabilityGrant` edges). Empty on
    /// `desired` / `resolved`.
    pub system_edges: Vec<WitGraphEdge>,
}

// =====================================================================
// Inspect — the Rust-side dual of the `system` interface
// =====================================================================

/// The Rust-side implementation of `host:inspect/system`.
///
/// Constructed once at the end of Phase 9 handoff and held for the
/// lifetime of the operator-facing inspector. Every accessor is a pure
/// projection of the borrowed graphs / registry — no mutation, no
/// caching, no allocation past the walk itself.
///
/// The three graph accessors ([`Inspect::desired_graph`],
/// [`Inspect::resolved_graph`], [`Inspect::running_graph`]) return a
/// [`WitSystemGraph`] each, matching the WIT surface. `running_graph`
/// is the only one that populates `divergence`.
#[derive(Debug, Clone)]
pub struct Inspect<'a> {
    graphs: &'a GraphSet,
    registry: &'a ProviderRegistry,
    // ADR-014 Phase-8 (WasmOS integration) — populated when the
    // Phase-8 hook (`wasmos-cm-selector`) picks a Component-Model
    // provider. `None` means "no CM provider selected yet" —
    // operator UX renders "component-model: (unbound)" in that case.
    cm_selection: Option<CmProviderInfo>,
}

impl<'a> Inspect<'a> {
    /// Wrap borrowed graph + registry references.
    #[must_use]
    pub const fn new(graphs: &'a GraphSet, registry: &'a ProviderRegistry) -> Self {
        Self {
            graphs,
            registry,
            cm_selection: None,
        }
    }

    /// Attach the ADR-014 Phase-8 resolved Component-Model provider
    /// (from [`wasmos-cm-selector`](../../wasmos_cm_selector/index.html)'s
    /// Phase-8 hook) to this [`Inspect`].
    ///
    /// Builder-style so an operator-UX driver can chain construction
    /// without a separate step:
    ///
    /// ```ignore
    /// let inspect = Inspect::new(&graphs, &registry)
    ///     .with_component_model_selection(Some(boot_with_cm.info.unwrap()));
    /// ```
    #[must_use]
    pub fn with_component_model_selection(mut self, info: Option<CmProviderInfo>) -> Self {
        self.cm_selection = info;
        self
    }

    /// Borrowed access to the underlying `GraphSet` — useful for
    /// callers who want to reach past the WIT shape (e.g. for
    /// `render_dmesg` on the whole set).
    #[must_use]
    pub const fn graph_set(&self) -> &GraphSet {
        self.graphs
    }

    /// Borrowed access to the underlying `ProviderRegistry`.
    #[must_use]
    pub const fn registry(&self) -> &ProviderRegistry {
        self.registry
    }

    // ----- surface (mirror of the WIT funcs) -----

    /// WIT: `get-machine-graph: func() -> machine-graph`.
    #[must_use]
    pub fn machine_graph(&self) -> WitMachineGraph {
        (&self.graphs.machine).into()
    }

    /// WIT: `get-desired-graph: func() -> system-graph`.
    #[must_use]
    pub fn desired_graph(&self) -> WitSystemGraph {
        let mut nodes = Vec::with_capacity(self.graphs.desired.requirements.len());
        for r in &self.graphs.desired.requirements {
            nodes.push(WitSystemNode {
                id: r.capability.as_str().to_string(),
                capability: r.capability.as_str().to_string(),
                provider: None,
                provenance: None,
                trust: None,
                state: WitNodeState::Absent,
                // `desired` records intent, not decision — so no
                // explanation and no selection reason.
                selection_reason: None,
                explanation: None,
                configuration: Vec::new(),
            });
        }
        WitSystemGraph {
            nodes,
            divergence: Vec::new(),
            system_nodes: Vec::new(),
            system_edges: Vec::new(),
        }
    }

    /// WIT: `get-resolved-graph: func() -> system-graph`.
    #[must_use]
    pub fn resolved_graph(&self) -> WitSystemGraph {
        WitSystemGraph {
            nodes: resolved_nodes(&self.graphs.resolved),
            divergence: Vec::new(),
            system_nodes: Vec::new(),
            system_edges: Vec::new(),
        }
    }

    /// WIT: `get-running-graph: func() -> system-graph`.
    ///
    /// This is the only view that populates `divergence` and the
    /// Phase-6.10 companion `system_nodes` / `system_edges` — the whole
    /// point of naming resolved vs. running separately is so operator
    /// UX can flag the mismatches (design §13) and see the dynamic
    /// component/grant graph the populators recorded post-handoff.
    #[must_use]
    pub fn running_graph(&self) -> WitSystemGraph {
        let nodes = running_nodes(&self.graphs.running, &self.graphs.resolved);
        let divergence = self
            .graphs
            .divergence()
            .iter()
            .map(WitDivergence::from)
            .collect();
        let system_nodes = self
            .graphs
            .running
            .system_nodes()
            .iter()
            .map(WitGraphNode::from)
            .collect();
        let system_edges = self
            .graphs
            .running
            .system_edges()
            .iter()
            .map(WitGraphEdge::from)
            .collect();
        WitSystemGraph {
            nodes,
            divergence,
            system_nodes,
            system_edges,
        }
    }

    /// WIT: `capabilities: func() -> list<capability>`.
    ///
    /// Returns every capability that has at least one registered
    /// provider, in the registry's insertion order (which for the
    /// `BTreeMap`-backed registry is lexicographic on the id).
    #[must_use]
    pub fn capabilities(&self) -> Vec<WitCapability> {
        self.registry
            .capabilities()
            .iter()
            .map(|c| {
                // The registry only stores providers, not `Capability`
                // records — so we synthesize a minimal `WitCapability`
                // from the id. A future Phase-10.N can widen this to
                // read a Capability catalog if one lands.
                WitCapability {
                    id: c.as_str().to_string(),
                    version: None,
                    summary: None,
                    tags: Vec::new(),
                }
            })
            .collect()
    }

    /// WIT: `providers: func() -> list<provider>`.
    ///
    /// Order: for each capability the registry lists (lexicographic on
    /// the id per the `BTreeMap` backing), providers in insertion
    /// order. Insertion order within a capability is Phase-4's
    /// determinism axis and is preserved.
    #[must_use]
    pub fn providers(&self) -> Vec<WitProvider> {
        let mut out = Vec::new();
        for cap in self.registry.capabilities() {
            for p in self.registry.providers_for(&cap) {
                out.push(WitProvider::from(p));
            }
        }
        out
    }

    /// WIT: `provider-for: func(capability: capability-id) -> option<provider>`.
    ///
    /// Returns the first provider registered for the given capability —
    /// the resolver's tie-break axis is insertion order, so first-hit
    /// is the operator's mental model.
    #[must_use]
    pub fn provider_for(&self, capability: &str) -> Option<WitProvider> {
        let cap_id = CapabilityId::new(capability).ok()?;
        self.registry
            .providers_for(&cap_id)
            .first()
            .map(WitProvider::from)
    }

    /// WIT: `explain: func(node: node-id) -> option<resolution-explanation>`.
    ///
    /// Returns `None` for unknown ids and for running nodes that have
    /// no corresponding resolved node (truly divergent — a Phase-9
    /// scenario).
    #[must_use]
    pub fn explain(&self, node: &str) -> Option<WitResolutionExplanation> {
        let id = NodeId::new(node).ok()?;
        self.graphs
            .explain(&id)
            .as_ref()
            .map(WitResolutionExplanation::from)
    }

    /// ADR-014 Phase-8 introspection getter: return the mirror of the
    /// Component-Model provider `wasmcm-selector::select` returned
    /// at Phase 8, or `None` if no CM provider was selected.
    ///
    /// The mirror is regenerated on every call — `CmProviderInfo`
    /// is `Copy` and the transform is cheap.
    #[must_use]
    pub fn component_model_selection(&self) -> Option<WitComponentModelSelection> {
        self.cm_selection.as_ref().map(Into::into)
    }
}

/// Convert every [`ResolvedNode`] into a [`WitSystemNode`].
fn resolved_nodes(g: &ResolvedGraph) -> Vec<WitSystemNode> {
    let mut out = Vec::with_capacity(g.nodes.len());
    for n in &g.nodes {
        out.push(resolved_node_to_wit(n));
    }
    out
}

fn resolved_node_to_wit(n: &ResolvedNode) -> WitSystemNode {
    WitSystemNode {
        id: n.capability.as_str().to_string(),
        capability: n.capability.as_str().to_string(),
        provider: Some(n.provider.id.as_str().to_string()),
        provenance: Some(n.provenance.into()),
        trust: Some(n.trust_properties.into()),
        state: WitNodeState::Absent,
        selection_reason: Some(n.selection_reason.clone()),
        explanation: Some(WitResolutionExplanation::from(&n.explanation)),
        configuration: config_to_wit(&n.provider.configuration),
    }
}

/// Convert every [`RunningNode`] into a [`WitSystemNode`], enriching
/// with the resolver's explanation when the capabilities line up.
fn running_nodes(r: &RunningGraph, resolved: &ResolvedGraph) -> Vec<WitSystemNode> {
    let mut out = Vec::with_capacity(r.nodes.len());
    for n in &r.nodes {
        let explanation = resolved
            .explanation_for(&n.capability)
            .map(WitResolutionExplanation::from);
        out.push(running_node_to_wit(n, explanation));
    }
    out
}

fn running_node_to_wit(
    n: &RunningNode,
    explanation: Option<WitResolutionExplanation>,
) -> WitSystemNode {
    WitSystemNode {
        id: n.id.as_str().to_string(),
        capability: n.capability.as_str().to_string(),
        provider: Some(n.provider.as_str().to_string()),
        provenance: Some(n.provenance.into()),
        trust: Some(n.trust.into()),
        state: n.state.into(),
        selection_reason: Some(n.selection_reason.clone()),
        explanation,
        configuration: config_to_wit(&n.configuration),
    }
}

// Small compile-time proof that the WIT types we mirror are exactly
// the ones we handle. This trips at compile-time if someone renames a
// public wasmos-graph / wasmos-capability type without updating the
// mirror.
const _: fn() = || {
    let _: fn(&Capability) -> WitCapability = |c| c.into();
    let _: fn(&Provider) -> WitProvider = |p| p.into();
    let _: fn(&ResolutionExplanation) -> WitResolutionExplanation = |e| e.into();
    let _: fn(&Divergence) -> WitDivergence = |d| d.into();
    let _: fn(&MachineGraph) -> WitMachineGraph = |m| m.into();
    let _: fn(&WasmFeature) -> WitWasmFeature = |f| f.into();
    let _: fn(ProviderProvenance) -> WitProviderProvenance = Into::into;
    let _: fn(ProviderTrust) -> WitTrustProperties = Into::into;
    let _: fn(RequirementClass) -> WitRequirementClass = Into::into;
    let _: fn(NodeState) -> WitNodeState = Into::into;
    let _: fn(DivergenceKind) -> WitDivergenceKind = Into::into;
    let _: fn(&SystemNode) -> WitGraphNode = |n| n.into();
    let _: fn(&SystemEdge) -> WitGraphEdge = |e| e.into();
    let _: fn(SystemNodeKind) -> WitGraphNodeKind = Into::into;
    let _: fn(SystemEdgeKind) -> WitGraphEdgeKind = Into::into;
    let _: fn(&CmProviderInfo) -> WitComponentModelSelection = |i| i.into();
    let _: fn(CmProviderKind) -> WitCmProviderKind = Into::into;
};

// Silence "used only by tests" hints on the small helpers the tests
// import but the public API of the crate itself does not re-export.
#[allow(dead_code)]
fn _proof_provider_id_used(_: ProviderId) {}

// =====================================================================
// render — design §24 operator-UX renderers
// =====================================================================

/// Design §24 operator-UX renderers.
///
/// These consume the WIT-shape values (not the underlying Rust types)
/// so operator UX renders identically whether it read from an
/// in-process [`Inspect`] or from a real CM instantiation of
/// `host:inspect`. Every helper returns a `String` — no printing, no
/// I/O; the caller decides where the output goes.
pub mod render;

#[cfg(test)]
mod tests;
