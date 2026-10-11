//! Compact TOML-friendly schema.  Fields are `Option`-wrapped
//! or `#[serde(default)]` so a minimal manifest parses.

use cognition_component_registry::TrustTier;
use cognition_pipeline_types::{
    Determinism, EdgeMode, ExecutionHint, ExecutionMode, NodeLifecycle, QueueConfig,
};
use serde::{Deserialize, Serialize};

/// Top-level manifest shape.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Manifest {
    /// Pipeline-level execution mode (§22).
    pub execution_mode: ExecutionMode,
    /// Pipeline-level determinism claim (§65).
    pub determinism: Determinism,
    /// Minimum trust tier for nodes (§57).
    pub trust_floor: TrustTier,
    /// Capabilities the pipeline grants (§56).
    pub granted_capabilities: Vec<String>,
    /// Every node.
    pub nodes: Vec<ManifestNode>,
    /// Every edge.
    pub edges: Vec<ManifestEdge>,
}

/// Per-node manifest entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestNode {
    /// Node identifier — unique within the manifest.
    pub id: String,
    /// Component reference the node instantiates.
    pub component: String,
    /// Lifecycle shape (§21).  Optional; defaults to Function.
    #[serde(default)]
    pub lifecycle: NodeLifecycle,
    /// Per-node determinism tier.  Optional; defaults to Audit.
    #[serde(default)]
    pub determinism: Determinism,
    /// Execution hint.  Optional; defaults to None.
    #[serde(default)]
    pub hint: ExecutionHint,
}

/// Per-edge manifest entry.  Ports are compact strings
/// (`"node.port"`) and the TypeTag is a compact string
/// (`"package/interface#name"`) rather than a nested table —
/// keeps a manifest short + editor-friendly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestEdge {
    /// Producer endpoint — `"node.port"` string.
    pub source: String,
    /// Consumer endpoint — `"node.port"` string.
    pub target: String,
    /// The TypeTag flowing across this edge —
    /// `"package/interface#name"` string.  Both endpoints stamp
    /// the same tag; consumers wanting distinct producer +
    /// consumer tags fall back to the direct
    /// [`PipelineGraph`] shape rather than the manifest.
    ///
    /// [`PipelineGraph`]: cognition_pipeline_validate::PipelineGraph
    pub tag: String,
    /// How data flows across this edge (§6).  Optional;
    /// defaults to Value.
    #[serde(default)]
    pub mode: EdgeMode,
    /// Queue behavior for stream-mode edges (§25).  Optional.
    #[serde(default)]
    pub queue: Option<QueueConfig>,
}
