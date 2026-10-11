//! Parse entry points — TOML manifest → TypedPlan.

use crate::schema::Manifest;
use cognition_pipeline_types::TypeTag;
use cognition_typed_plan::{BindingRef, TypedPlan};
use wasmos_compose::plan::{
    Capability, CapabilityLevel, ComponentSpec, DeterminismMode, ImportBinding, LinkageMode,
    PlanV1, Policy, ResourceLimits,
};

/// Failure modes for manifest parsing.
#[derive(Debug)]
#[non_exhaustive]
pub enum ManifestError {
    /// TOML lexer / structural parse failed.
    Toml(toml::de::Error),
    /// I/O error reading the manifest file.
    Io(std::io::Error),
    /// An edge's `source` or `target` string didn't parse as
    /// `"node.port"`.
    MalformedPort {
        /// Which side (`source` or `target`).
        side: &'static str,
        /// The offending string.
        value: String,
    },
    /// An edge's `tag` string didn't parse as
    /// `"package/interface#name"`.
    MalformedTag {
        /// The offending string.
        value: String,
    },
}

impl core::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ManifestError::Toml(e) => write!(f, "manifest TOML parse failed: {e}"),
            ManifestError::Io(e) => write!(f, "manifest read failed: {e}"),
            ManifestError::MalformedPort { side, value } => write!(
                f,
                "edge {side} `{value}` must be shaped `node.port`",
            ),
            ManifestError::MalformedTag { value } => write!(
                f,
                "edge tag `{value}` must be shaped `package/interface#name`",
            ),
        }
    }
}

impl std::error::Error for ManifestError {}

/// Parse a TOML string into a [`TypedPlan`].
pub fn from_toml_str_typed_plan(src: &str) -> Result<TypedPlan, ManifestError> {
    let manifest: Manifest = toml::from_str(src).map_err(ManifestError::Toml)?;
    from_manifest(manifest)
}

/// Read + parse a TOML file at `path` into a [`TypedPlan`].
pub fn from_toml_typed_plan(
    path: impl AsRef<std::path::Path>,
) -> Result<TypedPlan, ManifestError> {
    let src = std::fs::read_to_string(path.as_ref()).map_err(ManifestError::Io)?;
    from_toml_str_typed_plan(&src)
}

fn map_determinism(d: cognition_pipeline_types::Determinism) -> DeterminismMode {
    use cognition_pipeline_types::Determinism as D;
    match d {
        D::Strict => DeterminismMode::Strict,
        D::Audit => DeterminismMode::Audit,
        D::Relaxed => DeterminismMode::Relaxed,
        _ => DeterminismMode::Audit,
    }
}

fn from_manifest(manifest: Manifest) -> Result<TypedPlan, ManifestError> {
    let components: Vec<ComponentSpec> = manifest
        .nodes
        .iter()
        .map(|n| ComponentSpec {
            id: n.id.clone(),
            digest: Vec::new(),
            source: Some(n.component.clone()),
        })
        .collect();

    // Parse each edge into a temporary tuple so we can push the
    // ImportBinding + populate side-tables afterward.
    #[derive(Clone)]
    struct ParsedEdge {
        src_node: String,
        src_port: String,
        tgt_node: String,
        tgt_port: String,
        tag: TypeTag,
        mode: cognition_pipeline_types::EdgeMode,
        queue: Option<cognition_pipeline_types::QueueConfig>,
    }
    let mut parsed_edges: Vec<ParsedEdge> = Vec::with_capacity(manifest.edges.len());
    for e in &manifest.edges {
        let tag = parse_tag(&e.tag)?;
        let (src_node, src_port) = parse_port(&e.source, "source")?;
        let (tgt_node, tgt_port) = parse_port(&e.target, "target")?;
        parsed_edges.push(ParsedEdge {
            src_node,
            src_port,
            tgt_node,
            tgt_port,
            tag,
            mode: e.mode,
            queue: e.queue,
        });
    }

    let bindings: Vec<ImportBinding> = parsed_edges
        .iter()
        .map(|p| ImportBinding {
            consumer_id: Some(p.tgt_node.clone()),
            import_name: p.tgt_port.clone(),
            provider_id: p.src_node.clone(),
            export_name: p.src_port.clone(),
            rename: None,
        })
        .collect();

    let capabilities: Vec<Capability> = manifest
        .granted_capabilities
        .iter()
        .map(|cap| Capability {
            name: cap.clone(),
            level: CapabilityLevel::Required,
        })
        .collect();

    let root = manifest
        .nodes
        .first()
        .map(|n| n.id.clone())
        .unwrap_or_default();

    let plan = PlanV1 {
        version: "1".into(),
        root,
        components,
        bindings,
        secrets: Vec::new(),
        policy: Policy {
            determinism: map_determinism(manifest.determinism),
            capabilities,
            tenant: None,
            limits: ResourceLimits {
                cpu_ms: None,
                memory_bytes: None,
                io_ops: None,
            },
        },
        linkage: LinkageMode::Static,
        explicit_exports: Vec::new(),
    };
    let mut tp = TypedPlan::from_plan(plan).with_execution_mode(manifest.execution_mode);

    // Populate side-tables in the same order the bindings were
    // pushed.
    for (edge, binding) in parsed_edges.iter().zip(tp.plan.bindings.clone().iter()) {
        let br = BindingRef::from_binding(binding);
        tp = tp
            .with_type(br.clone(), edge.tag.clone())
            .with_mode(br.clone(), edge.mode);
        if let Some(q) = edge.queue {
            tp = tp.with_queue(br, q);
        }
    }

    // Per-node side-tables (lifecycle / hint / determinism).
    for n in &manifest.nodes {
        if n.lifecycle != cognition_pipeline_types::NodeLifecycle::Function {
            tp.lifecycles.insert(n.id.clone(), n.lifecycle);
        }
        if n.hint != cognition_pipeline_types::ExecutionHint::None {
            tp.hints.insert(n.id.clone(), n.hint.clone());
        }
        if n.determinism != manifest.determinism {
            tp.node_determinism.insert(n.id.clone(), n.determinism);
        }
    }

    Ok(tp)
}

fn parse_port(s: &str, side: &'static str) -> Result<(String, String), ManifestError> {
    let (node, port) = s.split_once('.').ok_or_else(|| ManifestError::MalformedPort {
        side,
        value: s.to_string(),
    })?;
    if node.is_empty() || port.is_empty() {
        return Err(ManifestError::MalformedPort {
            side,
            value: s.to_string(),
        });
    }
    Ok((node.to_string(), port.to_string()))
}

fn parse_tag(s: &str) -> Result<TypeTag, ManifestError> {
    // Format: package/interface#name
    let (package_iface, name) = s.split_once('#').ok_or_else(|| ManifestError::MalformedTag {
        value: s.to_string(),
    })?;
    let (package, interface) = package_iface
        .rsplit_once('/')
        .ok_or_else(|| ManifestError::MalformedTag {
            value: s.to_string(),
        })?;
    if package.is_empty() || interface.is_empty() || name.is_empty() {
        return Err(ManifestError::MalformedTag {
            value: s.to_string(),
        });
    }
    Ok(TypeTag::new(package, interface, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_manifest_parses() {
        let src = r#"
[[nodes]]
id = "a"
component = "cognition:decode"

[[nodes]]
id = "b"
component = "cognition:sink"

[[edges]]
source = "a.out"
target = "b.in"
tag = "tegmentum:cognition-vision@1.0.0/types#image"
"#;
        let tp = from_toml_str_typed_plan(src).unwrap();
        assert_eq!(tp.plan.components.len(), 2);
        assert_eq!(tp.plan.bindings.len(), 1);
        assert_eq!(tp.plan.bindings[0].provider_id, "a");
        assert_eq!(tp.plan.bindings[0].export_name, "out");
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        assert_eq!(tp.type_of(&br).unwrap().name, "image");
    }

    #[test]
    fn full_manifest_parses_every_field() {
        let src = r#"
execution_mode = "stream"
determinism = "strict"
trust_floor = "vendor"
granted_capabilities = ["host:camera@1.0.0"]

[[nodes]]
id = "cam"
component = "cognition:webcam"
lifecycle = "resource-instance"
determinism = "strict"

[[nodes]]
id = "detector"
component = "cognition:palm-detect"
hint = { kind = "prefer-gpu" }

[[edges]]
source = "cam.frame"
target = "detector.image"
tag = "tegmentum:cognition-vision@1.0.0/types#image"
mode = "stream"
queue = { capacity = 1, policy = "latest-only" }
"#;
        use cognition_pipeline_types::{
            Determinism, EdgeMode, ExecutionMode, NodeLifecycle, QueuePolicy,
        };
        let tp = from_toml_str_typed_plan(src).unwrap();
        assert_eq!(tp.execution_mode, ExecutionMode::Stream);
        assert_eq!(tp.plan.policy.determinism, DeterminismMode::Strict);
        assert_eq!(tp.plan.policy.capabilities.len(), 1);
        assert_eq!(tp.plan.policy.capabilities[0].name, "host:camera@1.0.0");
        assert_eq!(
            tp.lifecycle_of("cam"),
            NodeLifecycle::ResourceInstance,
        );
        assert_eq!(tp.determinism_of("cam"), Determinism::Strict);
        assert_eq!(
            tp.hint_of("detector"),
            cognition_pipeline_types::ExecutionHint::PreferGpu,
        );
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        assert_eq!(tp.mode_of(&br), EdgeMode::Stream);
        let q = tp.queue_of(&br).unwrap();
        assert_eq!(q.policy, QueuePolicy::LatestOnly);
    }

    #[test]
    fn malformed_port_is_rejected() {
        let src = r#"
[[nodes]]
id = "a"
component = "cognition:decode"

[[edges]]
source = "no-dot-here"
target = "a.in"
tag = "tegmentum:cognition-vision@1.0.0/types#image"
"#;
        match from_toml_str_typed_plan(src) {
            Err(ManifestError::MalformedPort { side, value }) => {
                assert_eq!(side, "source");
                assert_eq!(value, "no-dot-here");
            }
            other => panic!("expected MalformedPort, got {other:?}"),
        }
    }

    #[test]
    fn malformed_tag_is_rejected() {
        let src = r#"
[[nodes]]
id = "a"
component = "cognition:decode"

[[edges]]
source = "a.out"
target = "a.in"
tag = "not-a-tag"
"#;
        match from_toml_str_typed_plan(src) {
            Err(ManifestError::MalformedTag { value }) => {
                assert_eq!(value, "not-a-tag");
            }
            other => panic!("expected MalformedTag, got {other:?}"),
        }
    }

    #[test]
    fn empty_manifest_produces_empty_typed_plan() {
        let tp = from_toml_str_typed_plan("").unwrap();
        assert!(tp.plan.components.is_empty());
        assert!(tp.plan.bindings.is_empty());
    }

    #[test]
    fn tag_with_versioned_package_parses() {
        let src = r#"
[[nodes]]
id = "a"
component = "c"

[[edges]]
source = "a.out"
target = "a.in"
tag = "tegmentum:cognition-vision@1.0.0/types#classification-list"
"#;
        let tp = from_toml_str_typed_plan(src).unwrap();
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        let tag = tp.type_of(&br).unwrap();
        assert_eq!(tag.package, "tegmentum:cognition-vision@1.0.0");
        assert_eq!(tag.interface, "types");
        assert_eq!(tag.name, "classification-list");
    }
}
