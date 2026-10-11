//! [`Diagnostic`], [`PortRef`], [`Severity`] — the structured
//! payload every renderer consumes.

use cognition_pipeline_types::{AdapterPath, CompatibilityError, TypeTag};

/// Severity level of one diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum Severity {
    /// The pipeline can't be resolved as authored.
    Error,
    /// The pipeline is resolvable but the resolver had to make a
    /// judgment call the user should confirm — e.g. the compat
    /// engine escalated to Adaptable and the user must accept a
    /// chain (§12).
    Warning,
    /// Informational note — surfaced alongside another
    /// diagnostic to point at additional context.
    Note,
    /// Actionable hint attached to another diagnostic.
    Help,
}

/// Reference to one port on one node in the pipeline graph.
///
/// Both endpoint ports of an edge live in a [`Diagnostic`], so
/// diagnostics don't need a global node/edge id resolver.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PortRef {
    /// Node identifier as it appears in the pipeline manifest
    /// (e.g. `palm-detector`, `landmark-model`).
    pub node: String,
    /// Port name on that node (e.g. `boxes`, `input`).
    pub port: String,
    /// The type declared on that port.
    pub tag: TypeTag,
}

impl PortRef {
    /// Convenience constructor.
    pub fn new(
        node: impl Into<String>,
        port: impl Into<String>,
        tag: TypeTag,
    ) -> Self {
        Self {
            node: node.into(),
            port: port.into(),
            tag,
        }
    }

    /// Human-readable `node.port` renderer.
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.node, self.port)
    }
}

/// One structured pipeline diagnostic.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Diagnostic {
    /// Severity level.
    pub severity: Severity,
    /// Stable E- / N- / W-code (see `codes.rs`).  Stored as an
    /// owned String so downstream serde deserialization works —
    /// the code constants are static, but the deserialization
    /// path can produce owned copies without inflating call
    /// sites.
    pub code: String,
    /// One-line prose headline (rendered on the first line after
    /// the code).
    pub message: String,
    /// Producer-side edge endpoint.
    pub source: PortRef,
    /// Consumer-side edge endpoint.
    pub target: PortRef,
    /// Structured reasons the compat engine couldn't declare
    /// [`Compatibility::Direct`].  Empty when the diagnostic
    /// isn't about a compatibility failure.
    ///
    /// [`Compatibility::Direct`]: cognition_pipeline_types::Compatibility::Direct
    pub reasons: Vec<CompatibilityError>,
    /// Adapter chains the registry surfaced.  Empty when no
    /// bridging chain was found (incompatible edge) or when the
    /// registry wasn't consulted.
    pub suggestions: Vec<AdapterPath>,
}
