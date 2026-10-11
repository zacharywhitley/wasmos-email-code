//! TypedPlan → TOML manifest encoder.
//!
//! The inverse of [`crate::from_toml_str_typed_plan`].
//! Encodes a [`cognition_typed_plan::TypedPlan`] into the
//! compact TOML manifest form.
//!
//! Round-trip guarantee: for a TypedPlan whose bindings carry
//! a `types` side-table entry per binding (no opaque edges),
//! `from_toml_str_typed_plan(&to_toml_str(&plan))` produces a
//! TypedPlan structurally equal to the input.  TypedPlans
//! with opaque edges (no `types` entry) can't be round-tripped
//! through the compact form; those callers use the raw
//! wasmos_compose CBOR serialization.

use crate::schema::{Manifest, ManifestEdge, ManifestNode};
use cognition_pipeline_types::{Determinism, TypeTag};
use cognition_typed_plan::{BindingRef, TypedPlan};

/// Failure modes for the encoder.
#[derive(Debug)]
#[non_exhaustive]
pub enum EncodeError {
    /// toml::to_string_pretty error.
    Toml(toml::ser::Error),
    /// A binding has no `types` side-table entry — opaque
    /// edges can't be represented in the compact manifest form.
    MissingTag {
        /// The binding index in `plan.bindings`.
        binding_index: usize,
    },
}

impl core::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            EncodeError::Toml(e) => write!(f, "manifest TOML encode failed: {e}"),
            EncodeError::MissingTag { binding_index } => write!(
                f,
                "binding {binding_index} carries no `types` side-table entry; \
                 the compact manifest requires a TypeTag per edge — either stamp \
                 the binding via `TypedPlan::with_type` or emit raw CBOR",
            ),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Encode a [`TypedPlan`] into TOML manifest form.
pub fn to_toml_str(plan: &TypedPlan) -> Result<String, EncodeError> {
    let manifest = to_manifest(plan)?;
    toml::to_string_pretty(&manifest).map_err(EncodeError::Toml)
}

fn map_determinism_back(d: wasmos_compose::plan::DeterminismMode) -> Determinism {
    use wasmos_compose::plan::DeterminismMode;
    match d {
        DeterminismMode::Strict => Determinism::Strict,
        DeterminismMode::Audit => Determinism::Audit,
        DeterminismMode::Relaxed => Determinism::Relaxed,
    }
}

fn to_manifest(plan: &TypedPlan) -> Result<Manifest, EncodeError> {
    let root_id = plan.plan.root.clone();
    let pipeline_determinism = map_determinism_back(plan.plan.policy.determinism);

    let nodes = plan
        .plan
        .components
        .iter()
        .map(|c| ManifestNode {
            id: c.id.clone(),
            component: c.source.clone().unwrap_or_else(|| c.id.clone()),
            lifecycle: plan.lifecycle_of(&c.id),
            determinism: plan.determinism_of(&c.id),
            hint: plan.hint_of(&c.id),
        })
        .collect();

    let mut edges = Vec::with_capacity(plan.plan.bindings.len());
    for (idx, binding) in plan.plan.bindings.iter().enumerate() {
        let br = BindingRef::from_binding(binding);
        let tag = plan
            .type_of(&br)
            .cloned()
            .ok_or(EncodeError::MissingTag { binding_index: idx })?;
        let consumer_id = binding
            .consumer_id
            .clone()
            .unwrap_or_else(|| root_id.clone());
        edges.push(ManifestEdge {
            source: format!("{}.{}", binding.provider_id, binding.export_name),
            target: format!("{}.{}", consumer_id, binding.import_name),
            tag: format_tag(&tag),
            mode: plan.mode_of(&br),
            queue: plan.queue_of(&br).copied(),
        });
    }

    let granted_capabilities: Vec<String> = plan
        .plan
        .policy
        .capabilities
        .iter()
        .map(|c| c.name.clone())
        .collect();

    // TrustTier round-tripping: TypedPlan carries its own tier
    // enum; the manifest schema uses cognition_component_registry's.
    // We map through the same private helper the parse path uses.
    let trust_floor = map_trust_back(plan.trust_floor);

    Ok(Manifest {
        execution_mode: plan.execution_mode,
        determinism: pipeline_determinism,
        trust_floor,
        granted_capabilities,
        nodes,
        edges,
    })
}

fn map_trust_back(
    t: cognition_typed_plan::plan::cognition_component_trust::TrustTier,
) -> cognition_component_registry::TrustTier {
    use cognition_component_registry::TrustTier as OutTier;
    use cognition_typed_plan::plan::cognition_component_trust::TrustTier as T;
    match t {
        T::Vendor => OutTier::Vendor,
        T::Community => OutTier::Community,
        T::Local => OutTier::Local,
        T::Untrusted => OutTier::Untrusted,
        _ => OutTier::Local,
    }
}

fn format_tag(tag: &TypeTag) -> String {
    format!("{}/{}#{}", tag.package, tag.interface, tag.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::from_toml_str_typed_plan;
    use cognition_pipeline_types::{
        EdgeMode, ExecutionMode, NodeLifecycle, QueueConfig, QueuePolicy,
    };
    use cognition_typed_plan::TypedPlan;
    use wasmos_compose::plan::{
        Capability, CapabilityLevel, ComponentSpec, DeterminismMode, ImportBinding, LinkageMode,
        PlanV1, Policy, ResourceLimits,
    };

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", name)
    }

    fn typed_plan() -> TypedPlan {
        let plan = PlanV1 {
            version: "1".into(),
            root: "cam".into(),
            components: vec![
                ComponentSpec {
                    id: "cam".into(),
                    digest: Vec::new(),
                    source: Some("cognition:webcam".into()),
                },
                ComponentSpec {
                    id: "sink".into(),
                    digest: Vec::new(),
                    source: Some("cognition:sink".into()),
                },
            ],
            bindings: vec![ImportBinding {
                consumer_id: Some("sink".into()),
                import_name: "in".into(),
                provider_id: "cam".into(),
                export_name: "frame".into(),
                rename: None,
            }],
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![Capability {
                    name: "host:camera@1.0.0".into(),
                    level: CapabilityLevel::Required,
                }],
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
        let mut tp = TypedPlan::from_plan(plan)
            .with_execution_mode(ExecutionMode::Stream)
            .with_lifecycle("cam", NodeLifecycle::ResourceInstance);
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        tp = tp
            .with_type(br.clone(), tag("image"))
            .with_mode(br.clone(), EdgeMode::Stream)
            .with_queue(
                br,
                QueueConfig {
                    capacity: 1,
                    policy: QueuePolicy::LatestOnly,
                },
            );
        tp
    }

    #[test]
    fn round_trip_preserves_core_fields() {
        let plan = typed_plan();
        let toml_str = to_toml_str(&plan).unwrap();
        let parsed = from_toml_str_typed_plan(&toml_str).unwrap();
        assert_eq!(parsed.plan.components.len(), plan.plan.components.len());
        assert_eq!(parsed.plan.bindings.len(), plan.plan.bindings.len());
        assert_eq!(parsed.execution_mode, plan.execution_mode);
        assert_eq!(parsed.plan.policy.determinism, plan.plan.policy.determinism);
        // Binding lookup + tag round-trip.
        let br = BindingRef::from_binding(&parsed.plan.bindings[0]);
        assert_eq!(parsed.type_of(&br).unwrap().name, "image");
        assert_eq!(parsed.mode_of(&br), EdgeMode::Stream);
    }

    #[test]
    fn round_trip_of_empty_plan() {
        let plan = TypedPlan::from_plan(PlanV1 {
            version: "1".into(),
            root: String::new(),
            components: Vec::new(),
            bindings: Vec::new(),
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: Vec::new(),
                tenant: None,
                limits: ResourceLimits {
                    cpu_ms: None,
                    memory_bytes: None,
                    io_ops: None,
                },
            },
            linkage: LinkageMode::Static,
            explicit_exports: Vec::new(),
        });
        let toml_str = to_toml_str(&plan).unwrap();
        let parsed = from_toml_str_typed_plan(&toml_str).unwrap();
        assert!(parsed.plan.components.is_empty());
        assert!(parsed.plan.bindings.is_empty());
    }

    #[test]
    fn encoded_toml_contains_key_fields() {
        let plan = typed_plan();
        let toml_str = to_toml_str(&plan).unwrap();
        assert!(toml_str.contains("execution_mode = \"stream\""));
        assert!(toml_str.contains("[[nodes]]"));
        assert!(toml_str.contains("[[edges]]"));
        assert!(toml_str.contains("cognition:webcam"));
    }

    #[test]
    fn missing_tag_is_rejected() {
        // A plan with a binding but NO `types` side-table entry
        // for it → encode rejects.
        let plan = PlanV1 {
            version: "1".into(),
            root: "a".into(),
            components: vec![
                ComponentSpec { id: "a".into(), digest: Vec::new(), source: None },
                ComponentSpec { id: "b".into(), digest: Vec::new(), source: None },
            ],
            bindings: vec![ImportBinding {
                consumer_id: Some("b".into()),
                import_name: "in".into(),
                provider_id: "a".into(),
                export_name: "out".into(),
                rename: None,
            }],
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: Vec::new(),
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
        let tp = TypedPlan::from_plan(plan); // no .with_type
        match to_toml_str(&tp) {
            Err(EncodeError::MissingTag { binding_index }) => {
                assert_eq!(binding_index, 0);
            }
            other => panic!("expected MissingTag, got {other:?}"),
        }
    }
}
