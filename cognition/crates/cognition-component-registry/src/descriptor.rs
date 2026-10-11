//! [`ComponentDescriptor`] — the registry entry shape, matching
//! the §14 spec sketch.
//!
//! A [`ComponentDescriptor`] describes ONE component (a distinct
//! wasm module).  Components can expose multiple operations
//! (§15), so the descriptor carries a `Vec<OperationDescriptor>`
//! rather than fusing the two.  Each operation has typed input
//! and output ports; a port carries the
//! [`cognition_pipeline_types::TypeTag`] the pipeline resolver
//! matches against.

use cognition_pipeline_types::TypeTag;

/// One component in the registry.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ComponentDescriptor {
    /// Component reference (a WIT package + name coordinate,
    /// e.g. `tegmentum:cognition/image-to-tensor`).  Unique
    /// within one registry.
    pub id: String,
    /// Version identifier — free-form SemVer string; the registry
    /// doesn't parse or compare it.  Multiple descriptors may
    /// share an `id` with different `version`s.
    pub version: String,
    /// Content digest (e.g. `sha256:…`) pinning the exact bytes.
    /// Registry doesn't verify — callers stamp this on ingest.
    pub digest: String,
    /// The component's WIT world — the imports it demands and
    /// the interfaces it exports.  Consumed by
    /// [`ComponentRegistry::implementations_of`] to answer "who
    /// exports this interface."
    ///
    /// [`ComponentRegistry::implementations_of`]: crate::ComponentRegistry::implementations_of
    pub world: WorldDescriptor,
    /// Operations this component exposes (§15).  A component can
    /// expose many, each with its own typed port set.
    pub operations: Vec<OperationDescriptor>,
    /// Human-readable metadata for listing / VelaFlow palette.
    pub metadata: ComponentMetadata,
    /// Capability TRIs the component needs at runtime — matches
    /// §56 (camera / filesystem / gpu / network / etc.).  The
    /// pipeline resolver joins these into the root pipeline's
    /// capability set.
    pub capabilities: Vec<String>,
    /// How + where to fetch the wasm bytes, and any environment
    /// requirements that gate execution.
    pub implementation: ImplementationMetadata,
    /// Trust tier for this component (§57).  Stamped by the
    /// resolver from signature + provenance verification; a
    /// component with no known provenance defaults to
    /// [`TrustTier::Local`].
    #[cfg_attr(feature = "serde", serde(default))]
    pub trust: TrustTier,
}

/// Trust tier for a component descriptor (§57).
///
/// Ordering (strongest → weakest): Vendor → Community →
/// Local → Untrusted.  A pipeline claiming Strict determinism
/// (or a Strict trust floor) rejects components whose tier is
/// weaker; the enforcement rule mirrors the §65 determinism
/// pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum TrustTier {
    /// Vendor-signed component — the strongest tier.
    Vendor,
    /// Community-verified (multiple signatures, registry
    /// endorsement).
    Community,
    /// Locally-built or unsigned but from the user's own tree.
    /// The safe default for components without provenance.
    Local,
    /// Explicitly-untrusted (a red-team component, a
    /// user-flagged one).  §57 says these MUST NOT run without
    /// an explicit override.
    Untrusted,
}

impl Default for TrustTier {
    fn default() -> Self {
        TrustTier::Local
    }
}

impl core::fmt::Display for TrustTier {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            TrustTier::Vendor => "vendor",
            TrustTier::Community => "community",
            TrustTier::Local => "local",
            TrustTier::Untrusted => "untrusted",
        })
    }
}

impl TrustTier {
    /// Is this tier at least as strong as `other`?  Uses the
    /// Vendor < Community < Local < Untrusted ordering — Vendor
    /// is the STRONGEST claim (smaller ordinal).
    pub fn is_at_least(&self, other: TrustTier) -> bool {
        (*self as u8) <= (other as u8)
    }
}

/// The subset of a WIT world the registry cares about — imports
/// and exports at the interface level.  Full WIT structural
/// checking lives elsewhere; the registry consumes only the
/// interface identifiers.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WorldDescriptor {
    /// Interfaces the component imports (host or peer surface).
    pub imports: Vec<InterfaceRef>,
    /// Interfaces the component exports.
    pub exports: Vec<InterfaceRef>,
}

/// One WIT interface identifier — a package + interface name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InterfaceRef {
    /// The WIT package (e.g. `tegmentum:cognition-vision@1.0.0`).
    pub package: String,
    /// The interface name (e.g. `types`, `detect`, `crop`).
    pub interface: String,
}

impl InterfaceRef {
    /// Concise `package/interface` renderer for
    /// [`std::fmt::Display`]-style output.
    pub fn as_qualified(&self) -> String {
        format!("{}/{}", self.package, self.interface)
    }
}

/// One operation the component exposes.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OperationDescriptor {
    /// Operation name inside the component (e.g. `detect`,
    /// `resize`, `image-to-tensor`).
    pub name: String,
    /// Input ports, in declaration order.
    pub inputs: Vec<PortDescriptor>,
    /// Output ports, in declaration order.
    pub outputs: Vec<PortDescriptor>,
}

/// One typed port on an operation.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PortDescriptor {
    /// Port name (e.g. `image`, `roi`, `landmarks`).  Not the
    /// TypeTag's `name` — a port carrying an `image` type MAY
    /// itself be named `frame`.
    pub name: String,
    /// The TypeTag flowing through this port.
    pub tag: TypeTag,
}

/// Human-readable metadata for a component — the fields the
/// VelaFlow palette shows.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ComponentMetadata {
    /// Display name (may differ from the `id` — the id is a WIT
    /// coordinate, the display name is human-facing).
    pub display_name: String,
    /// One-line description.
    pub description: String,
    /// Publisher (e.g. `tegmentum`, `mediapipe-community`).
    pub author: String,
    /// SPDX license identifier (e.g. `MIT OR Apache-2.0`).
    pub license: String,
    /// Free-form tags for palette filtering (e.g. `["vision",
    /// "landmark", "hand"]`).
    pub tags: Vec<String>,
}

/// How + where to fetch the wasm binary, and what environment it
/// demands.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ImplementationMetadata {
    /// URI locator for the wasm bytes (e.g. `oci://…`,
    /// `https://…`, `file://…`).  Consumed by the resolver's
    /// artifact-source layer.
    pub artifact_uri: String,
    /// Target triple / component-model level (e.g.
    /// `wasm32-wasip2`, `component-model-preview3`).  Compared
    /// against [`Environment::supported_targets`] by
    /// [`executable_in`].
    ///
    /// [`Environment::supported_targets`]: crate::Environment::supported_targets
    /// [`executable_in`]: crate::ComponentRegistry::executable_in
    pub target: String,
    /// Runtime requirements (e.g. `webgpu`, `wasi-threads`,
    /// `jspi`).  Compared against
    /// [`Environment::runtime_features`] by
    /// [`executable_in`].
    ///
    /// [`Environment::runtime_features`]: crate::Environment::runtime_features
    /// [`executable_in`]: crate::ComponentRegistry::executable_in
    pub required_features: Vec<String>,
    /// Approximate wasm size in bytes, for VelaFlow filter hints.
    /// `0` = "unknown."
    pub size_bytes: u64,
}
