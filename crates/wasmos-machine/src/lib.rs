//! `wasmos-machine` — machine capability description for wasmos-init.
//!
//! Phase 2 of the phased rollout in ADR-0006 (design §7 and §8).
//!
//! The purpose of this crate is to answer the design's central question:
//!
//!   What machine did `WasmOS` actually start on?
//!
//! The answer is captured in a [`BootstrapCapabilities`] snapshot and,
//! after conversion, a [`MachineGraph`] — an operator-inspectable tree
//! that persists past boot alongside the resolved and running graphs.
//!
//! ## `FeatureCreature` integration model
//!
//! The design's rule (§7.3) is that `FeatureCreature` must have a core-Wasm
//! mode — feature detection required to bootstrap `WasmCM` must not itself
//! require the Component Model. `feature-creature` in `~/git/feature-creature/`
//! satisfies this exactly: a `detector.wasm` blob carries the feature
//! probes, invoked by a tiny host shim whose only capability is
//! `validate(bytes) -> bool`.
//!
//! In `WasmOS` terms:
//!
//! * On the host side (Rust runtime driving wasmos-init), a
//!   `feature-creature-host-wasmtime`-shaped adapter supplies the
//!   `validate` capability and drives the detector to produce a
//!   `BootstrapCapabilities` snapshot.
//! * On the guest side (wasmos-init itself running as wasm32), Phase 2
//!   accepts a caller-supplied [`ProbeSource`] that yields the snapshot.
//!   The bootstrap floor can be as thin as a host callback that hands
//!   over the pre-computed capability set.
//!
//! Phase 2 defines the types and a stub source. A real wasmtime host
//! adapter and a real guest-side probe extern land in Phase 5+ where the
//! bootstrap ABI grows the corresponding capability.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

// ---------------------------------------------------------------------
// WasmFeature
// ---------------------------------------------------------------------

/// A single core-WebAssembly (or adjacent) feature that a machine may
/// support. Mirrors the vocabulary from design §7.4.
///
/// Not intended as an exhaustive standards list — additions land here
/// as `WasmOS` grows to care about them. `Other(String)` lets callers
/// carry vendor-specific or forward-compat feature names without a
/// crate bump.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WasmFeature {
    /// Core wasm 1.0 baseline.
    CoreWasm,
    /// Bulk memory operations.
    BulkMemory,
    /// Multi-value results.
    MultiValue,
    /// Reference types.
    ReferenceTypes,
    /// SIMD.
    Simd,
    /// Threads / shared memory.
    Threads,
    /// Memory64.
    Memory64,
    /// GC.
    Gc,
    /// Exceptions.
    Exceptions,
    /// Tail calls.
    TailCalls,
    /// Native runtime support for the Component Model (§19).
    NativeComponentModel,
    /// Anything the type doesn't yet name.
    Other(String),
}

impl fmt::Display for WasmFeature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CoreWasm => "core-wasm",
            Self::BulkMemory => "bulk-memory",
            Self::MultiValue => "multi-value",
            Self::ReferenceTypes => "reference-types",
            Self::Simd => "simd",
            Self::Threads => "threads",
            Self::Memory64 => "memory64",
            Self::Gc => "gc",
            Self::Exceptions => "exceptions",
            Self::TailCalls => "tail-calls",
            Self::NativeComponentModel => "native-component-model",
            Self::Other(name) => name,
        })
    }
}

// ---------------------------------------------------------------------
// BootstrapCapabilities
// ---------------------------------------------------------------------

/// Immutable capability snapshot produced by `FeatureCreature` (design
/// §7.4). Everything the resolver treats as ground truth about the
/// machine.
///
/// `core_wasm_features` is the primary axis. `runtime_features` /
/// `host_features` / `native_interfaces` capture facilities that the
/// underlying runtime advertises but that aren't part of the wasm
/// standards taxonomy. `constraints` records negative facts the resolver
/// needs to respect (e.g. `no-jit`, `sandbox-forbids-syscall`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapCapabilities {
    /// Core wasm + adjacent features the runtime accepts.
    pub core_wasm_features: Vec<WasmFeature>,
    /// Runtime-supplied facilities (e.g. `wasmtime-async`, `wamr-jit`).
    pub runtime_features: Vec<String>,
    /// Host-supplied facilities (e.g. `browser`, `nodejs`, `workerd`).
    pub host_features: Vec<String>,
    /// WIT / native interfaces the host promises to satisfy without
    /// going through wasmos providers (e.g. `wasi:cli/environment`).
    pub native_interfaces: Vec<String>,
    /// Constraints the resolver must respect (e.g. `no-jit`).
    pub constraints: Vec<String>,
}

impl BootstrapCapabilities {
    /// Empty snapshot. Useful as a builder starting point and in tests.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            core_wasm_features: Vec::new(),
            runtime_features: Vec::new(),
            host_features: Vec::new(),
            native_interfaces: Vec::new(),
            constraints: Vec::new(),
        }
    }

    /// True iff `feature` was observed.
    #[must_use]
    pub fn has(&self, feature: &WasmFeature) -> bool {
        self.core_wasm_features.iter().any(|f| f == feature)
    }

    /// True iff the runtime advertised native Component Model support.
    /// Convenience because Phase 5's resolver hits this repeatedly.
    #[must_use]
    pub fn has_native_component_model(&self) -> bool {
        self.has(&WasmFeature::NativeComponentModel)
    }
}

// ---------------------------------------------------------------------
// ProbeSource
// ---------------------------------------------------------------------

/// Something that can produce a [`BootstrapCapabilities`] snapshot.
///
/// The design (§7.3) requires that the actual probing path be usable
/// before the Component Model is established, and the concrete choice
/// of probe host is deployment-specific:
///
/// * A wasmtime-hosted Rust embedder drives the feature-creature
///   detector via a `feature-creature-host-wasmtime`-shaped shim.
/// * A browser embedder invokes the same detector via a JS bootstrap.
/// * A pre-computed static snapshot ("we know we're running on
///   Wasmtime 47 with SIMD enabled") is a legitimate `ProbeSource` for
///   constrained environments.
///
/// This trait keeps the coupling loose — Phase 2 doesn't force any of
/// them; it just defines the shape.
pub trait ProbeSource {
    /// Return the current capability snapshot.
    ///
    /// # Errors
    ///
    /// Implementation-defined. If probing fails the caller should
    /// treat this as bootstrap failure and record an error event in
    /// the bootstrap log.
    fn probe(&self) -> Result<BootstrapCapabilities, ProbeError>;
}

/// Errors returned by [`ProbeSource::probe`]. Kept simple — most
/// callers only need to know a probe failed and get a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeError {
    /// Short diagnostic. Human-readable.
    pub message: String,
}

impl ProbeError {
    /// Convenience constructor.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

// ---------------------------------------------------------------------
// StaticProbeSource
// ---------------------------------------------------------------------

/// A `ProbeSource` that just returns a fixed snapshot. Useful for
/// tests, for pre-computed manifests, and as the initial Phase 2 stub
/// while the real feature-creature host adapter is under construction.
#[derive(Debug, Clone)]
pub struct StaticProbeSource {
    snapshot: BootstrapCapabilities,
}

impl StaticProbeSource {
    /// Wrap a snapshot.
    #[must_use]
    pub fn new(snapshot: BootstrapCapabilities) -> Self {
        Self { snapshot }
    }
}

impl ProbeSource for StaticProbeSource {
    fn probe(&self) -> Result<BootstrapCapabilities, ProbeError> {
        Ok(self.snapshot.clone())
    }
}

// ---------------------------------------------------------------------
// MachineGraph
// ---------------------------------------------------------------------

/// The design §8 machine graph: what `WasmOS` started on.
///
/// Kept as a shallow tree — the design's example is a two-level
/// `machine → runtime → [features]`. Deeper hierarchy is easy to add
/// later; the operator-inspection surface (§23, §24) doesn't need it
/// for the initial resolver work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineGraph {
    /// Top-level runtime name (e.g. `wasmtime`, `browser`, `wamr`,
    /// `workerd`). Free-form; not consumed by the resolver directly.
    pub runtime_name: String,
    /// Optional runtime version tag.
    pub runtime_version: Option<String>,
    /// Every core-wasm feature the runtime advertises as present.
    pub features_present: Vec<WasmFeature>,
    /// Features that the runtime specifically reports absent. Not
    /// merely "unlisted" — the resolver treats absence-by-omission
    /// differently from absence-by-report.
    pub features_absent: Vec<WasmFeature>,
    /// Host facilities carried through from `BootstrapCapabilities`.
    pub host_features: Vec<String>,
    /// Native / WIT interfaces the host promises to satisfy.
    pub native_interfaces: Vec<String>,
    /// Constraints the resolver must respect.
    pub constraints: Vec<String>,
    /// Whether the runtime advertised native Component Model support.
    /// Precomputed for the resolver's convenience — the axis matters
    /// often enough to hoist here.
    pub component_model_native: bool,
}

impl MachineGraph {
    /// Build a `MachineGraph` from a [`BootstrapCapabilities`] snapshot
    /// and a runtime label.
    ///
    /// `features_absent` is empty at construction — probes populate it
    /// via [`MachineGraph::mark_absent`] when they report specifically
    /// that a feature is unavailable.
    #[must_use]
    pub fn from_capabilities(
        runtime_name: impl Into<String>,
        runtime_version: Option<String>,
        caps: &BootstrapCapabilities,
    ) -> Self {
        Self {
            runtime_name: runtime_name.into(),
            runtime_version,
            features_present: caps.core_wasm_features.clone(),
            features_absent: Vec::new(),
            host_features: caps.host_features.clone(),
            native_interfaces: caps.native_interfaces.clone(),
            constraints: caps.constraints.clone(),
            component_model_native: caps.has_native_component_model(),
        }
    }

    /// Mark a feature as reported-absent. Idempotent; a feature can't
    /// be both present and absent — if it's present, this is a no-op.
    pub fn mark_absent(&mut self, feature: WasmFeature) {
        if self.features_present.iter().any(|f| f == &feature) {
            return;
        }
        if !self.features_absent.iter().any(|f| f == &feature) {
            self.features_absent.push(feature);
        }
    }

    /// True iff the runtime advertised `feature` as present.
    #[must_use]
    pub fn has_feature(&self, feature: &WasmFeature) -> bool {
        self.features_present.iter().any(|f| f == feature)
    }

    /// Render a shallow indented view for `wasmos graph --machine`.
    #[must_use]
    pub fn render(&self) -> String {
        use core::fmt::Write;
        let mut out = String::new();
        let _ = write!(&mut out, "machine\n└── runtime: {}", self.runtime_name);
        if let Some(v) = &self.runtime_version {
            let _ = write!(&mut out, " ({v})");
        }
        out.push('\n');
        for f in &self.features_present {
            let _ = write!(&mut out, "    ├── {f}\n");
        }
        for f in &self.features_absent {
            let _ = write!(&mut out, "    ├── {f} [absent]\n");
        }
        if self.component_model_native {
            out.push_str("    └── component-model [native]\n");
        } else {
            out.push_str("    └── component-model [absent]\n");
        }
        out
    }
}

// ---------------------------------------------------------------------
// Probe helper
// ---------------------------------------------------------------------

/// Convenience: probe a `ProbeSource` and produce a `MachineGraph` in
/// one call. Emits log events into `log` for the probe start, each
/// observed feature, and the completion.
///
/// # Errors
///
/// Propagates `ProbeError` from the underlying source; on error, an
/// `error` event is recorded in the log before returning.
pub fn build_machine_graph<S: ProbeSource>(
    source: &S,
    runtime_name: impl Into<String>,
    runtime_version: Option<String>,
    log: &mut wasmos_bootstrap_log::BootstrapLog,
) -> Result<MachineGraph, ProbeError> {
    let runtime_name = runtime_name.into();
    log.info("probe", "FeatureCreature start");
    let caps = match source.probe() {
        Ok(c) => c,
        Err(e) => {
            log.error("probe", "FeatureCreature failed");
            return Err(e);
        }
    };
    // Per-feature log line. On host the message carries the specific
    // feature name so tooling can grep for e.g. "simd supported"; on
    // wasm32 the log is discarded when `init` returns and the caller
    // reads only the numeric status code, so emitting `alloc::format!`
    // here would pull the full `core::fmt::write` / `pad_integral` /
    // `<WasmFeature as Display>::fmt` chain into `wasmos-init.wasm`
    // (~2 KiB of dead-on-arrival code). Emit a static marker on wasm32
    // and keep the rich message on host targets where tests assert on
    // it.
    for feature in &caps.core_wasm_features {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use alloc::string::ToString;
            let msg = alloc::format!("{feature} supported");
            log.info("probe", msg.as_str());
            // Cargo pedantic: intentional side-effect via ToString below.
            let _ = feature.to_string();
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = feature;
            log.info("probe", "feature supported");
        }
    }
    let graph = MachineGraph::from_capabilities(runtime_name, runtime_version, &caps);
    log.info("probe", "FeatureCreature done");
    Ok(graph)
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_bootstrap_log::BootstrapLog;

    fn snapshot_with(features: &[WasmFeature]) -> BootstrapCapabilities {
        let mut c = BootstrapCapabilities::empty();
        c.core_wasm_features.extend(features.iter().cloned());
        c
    }

    #[test]
    fn snapshot_lookups() {
        let s = snapshot_with(&[WasmFeature::CoreWasm, WasmFeature::Simd]);
        assert!(s.has(&WasmFeature::CoreWasm));
        assert!(s.has(&WasmFeature::Simd));
        assert!(!s.has(&WasmFeature::Threads));
        assert!(!s.has_native_component_model());
    }

    #[test]
    fn graph_from_snapshot_preserves_absence_axis() {
        let s = snapshot_with(&[WasmFeature::CoreWasm, WasmFeature::BulkMemory]);
        let mut g = MachineGraph::from_capabilities("wasmtime", Some(String::from("47.0.2")), &s);
        assert!(g.has_feature(&WasmFeature::CoreWasm));
        assert!(!g.has_feature(&WasmFeature::Threads));
        assert!(!g.component_model_native);

        g.mark_absent(WasmFeature::Threads);
        // Marking a present feature absent is a no-op.
        g.mark_absent(WasmFeature::CoreWasm);
        assert_eq!(g.features_absent.len(), 1);
        assert!(g.features_absent.iter().any(|f| f == &WasmFeature::Threads));
    }

    #[test]
    fn static_probe_source_round_trip() {
        let s = snapshot_with(&[WasmFeature::CoreWasm, WasmFeature::NativeComponentModel]);
        let source = StaticProbeSource::new(s.clone());
        let observed = source.probe().unwrap();
        assert_eq!(observed, s);
    }

    #[test]
    fn build_machine_graph_emits_events() {
        let s = snapshot_with(&[WasmFeature::CoreWasm, WasmFeature::Simd]);
        let source = StaticProbeSource::new(s);
        let mut log = BootstrapLog::new();
        let g = build_machine_graph(&source, "wasmtime", None, &mut log).unwrap();
        assert!(g.has_feature(&WasmFeature::Simd));
        let events: Vec<&str> = log.events().iter().map(|e| e.message.as_str()).collect();
        assert!(events.contains(&"FeatureCreature start"));
        assert!(events.contains(&"FeatureCreature done"));
        assert!(events.iter().any(|m| m.contains("simd supported")));
    }

    #[test]
    fn render_matches_design_shape() {
        let s = snapshot_with(&[WasmFeature::CoreWasm, WasmFeature::Simd]);
        let mut g = MachineGraph::from_capabilities("wasmtime", None, &s);
        g.mark_absent(WasmFeature::Threads);
        let out = g.render();
        assert!(out.contains("machine"));
        assert!(out.contains("runtime: wasmtime"));
        assert!(out.contains("core-wasm"));
        assert!(out.contains("simd"));
        assert!(out.contains("threads [absent]"));
        assert!(out.contains("component-model [absent]"));
    }
}
