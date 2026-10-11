//! [`ComponentRegistry`] — insert + query surface.
//!
//! The registry stores every [`ComponentDescriptor`] verbatim
//! and answers the five §14 queries by scanning the store with
//! per-query predicates.  Index structures (reverse-lookup maps
//! per interface / per TypeTag structural key) are deliberately
//! omitted for the initial slice — the scans are O(entries) and
//! the resolver-side call rate is low enough that a linear scan
//! is fine.  A future slice can add indices without changing the
//! trait shape.

use crate::descriptor::{ComponentDescriptor, InterfaceRef, OperationDescriptor};
use crate::environment::Environment;
use cognition_pipeline_types::{Compatibility, TypeTag};

/// The registry proper.
#[derive(Debug, Clone, Default)]
pub struct ComponentRegistry {
    entries: Vec<ComponentDescriptor>,
}

impl ComponentRegistry {
    /// A fresh, empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingest one component descriptor.  Returns the numeric
    /// handle for later introspection; callers typically discard
    /// it.  The registry doesn't dedupe on `id` — two
    /// descriptors with the same `id` but different `version` /
    /// `digest` coexist so the resolver can pick.
    pub fn insert(&mut self, descriptor: ComponentDescriptor) -> usize {
        let idx = self.entries.len();
        self.entries.push(descriptor);
        idx
    }

    /// How many descriptors live in this registry.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Empty-registry check.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterate every entry, in insertion order.
    pub fn entries(&self) -> impl Iterator<Item = &ComponentDescriptor> {
        self.entries.iter()
    }

    /// Fetch one by insertion index.
    pub fn get(&self, idx: usize) -> Option<&ComponentDescriptor> {
        self.entries.get(idx)
    }

    /// §14 query: every component with an operation whose input
    /// port accepts `tag` directly (structural + semantic match).
    /// Adapter-mediated compatibility is out of scope here —
    /// that's the adapter registry's job.
    pub fn consumers_of(&self, tag: &TypeTag) -> Vec<&ComponentDescriptor> {
        self.entries
            .iter()
            .filter(|d| d.operations.iter().any(|op| Self::op_consumes(op, tag)))
            .collect()
    }

    /// §14 query: every component with an operation whose output
    /// port produces `tag` directly.
    pub fn producers_of(&self, tag: &TypeTag) -> Vec<&ComponentDescriptor> {
        self.entries
            .iter()
            .filter(|d| d.operations.iter().any(|op| Self::op_produces(op, tag)))
            .collect()
    }

    /// §14 query: every (component, operation) pair whose input
    /// accepts `from` and whose output produces `to` — the raw
    /// converter candidates the adapter registry consults.
    pub fn converters(
        &self,
        from: &TypeTag,
        to: &TypeTag,
    ) -> Vec<(&ComponentDescriptor, &OperationDescriptor)> {
        let mut out = Vec::new();
        for d in &self.entries {
            for op in &d.operations {
                if Self::op_consumes(op, from) && Self::op_produces(op, to) {
                    out.push((d, op));
                }
            }
        }
        out
    }

    /// §14 query: every component that exports the named
    /// interface.
    pub fn implementations_of(&self, interface: &InterfaceRef) -> Vec<&ComponentDescriptor> {
        self.entries
            .iter()
            .filter(|d| d.world.exports.iter().any(|iref| iref == interface))
            .collect()
    }

    /// §14 query: every component whose implementation
    /// metadata's requirements are satisfied by `env`.
    ///
    /// Three predicates all must hold:
    /// 1. `impl.target` in `env.supported_targets` (or empty).
    /// 2. Every `impl.required_features` in `env.runtime_features`.
    /// 3. Every `component.capabilities` in
    ///    `env.granted_capabilities`.
    pub fn executable_in(&self, env: &Environment) -> Vec<&ComponentDescriptor> {
        self.entries
            .iter()
            .filter(|d| {
                env.supports_target(&d.implementation.target)
                    && env.has_all_features(d.implementation.required_features.iter())
                    && env.grants_all(d.capabilities.iter())
            })
            .collect()
    }

    fn op_consumes(op: &OperationDescriptor, tag: &TypeTag) -> bool {
        op.inputs
            .iter()
            .any(|p| matches!(p.tag.accepts(tag), Compatibility::Direct))
    }

    fn op_produces(op: &OperationDescriptor, tag: &TypeTag) -> bool {
        op.outputs
            .iter()
            .any(|p| matches!(p.tag.accepts(tag), Compatibility::Direct))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::{
        ComponentMetadata, ImplementationMetadata, InterfaceRef, OperationDescriptor,
        PortDescriptor, WorldDescriptor,
    };

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", name)
    }

    fn iref(interface: &str) -> InterfaceRef {
        InterfaceRef {
            package: "tegmentum:cognition-vision@1.0.0".into(),
            interface: interface.into(),
        }
    }

    fn desc(
        id: &str,
        inputs: Vec<TypeTag>,
        outputs: Vec<TypeTag>,
        exports: Vec<InterfaceRef>,
    ) -> ComponentDescriptor {
        ComponentDescriptor {
            id: id.into(),
            version: "1.0.0".into(),
            digest: "sha256:0000".into(),
            world: WorldDescriptor {
                imports: vec![],
                exports,
            },
            operations: vec![OperationDescriptor {
                name: "op".into(),
                inputs: inputs
                    .into_iter()
                    .enumerate()
                    .map(|(i, tag)| PortDescriptor {
                        name: format!("in{i}"),
                        tag,
                    })
                    .collect(),
                outputs: outputs
                    .into_iter()
                    .enumerate()
                    .map(|(i, tag)| PortDescriptor {
                        name: format!("out{i}"),
                        tag,
                    })
                    .collect(),
            }],
            metadata: ComponentMetadata::default(),
            capabilities: vec![],
            implementation: ImplementationMetadata {
                target: "wasm32-wasip2".into(),
                required_features: vec![],
                size_bytes: 0,
                artifact_uri: String::new(),
            },
        trust: Default::default(),
        }
    }

    #[test]
    fn consumers_of_returns_components_whose_input_accepts() {
        let mut reg = ComponentRegistry::new();
        reg.insert(desc(
            "detector",
            vec![tag("image")],
            vec![tag("detection-list")],
            vec![iref("detect")],
        ));
        reg.insert(desc(
            "cropper",
            vec![tag("image"), tag("bounding-box")],
            vec![tag("image")],
            vec![iref("crop")],
        ));
        reg.insert(desc(
            "classifier",
            vec![tag("tensor")],
            vec![tag("classification-list")],
            vec![iref("classify")],
        ));

        let consumers: Vec<&str> = reg
            .consumers_of(&tag("image"))
            .iter()
            .map(|d| d.id.as_str())
            .collect();
        assert!(consumers.contains(&"detector"));
        assert!(consumers.contains(&"cropper"));
        assert!(!consumers.contains(&"classifier"));
    }

    #[test]
    fn producers_of_returns_components_whose_output_produces() {
        let mut reg = ComponentRegistry::new();
        reg.insert(desc(
            "detector",
            vec![tag("image")],
            vec![tag("detection-list")],
            vec![iref("detect")],
        ));
        reg.insert(desc(
            "cropper",
            vec![tag("image"), tag("bounding-box")],
            vec![tag("image")],
            vec![iref("crop")],
        ));
        let producers: Vec<&str> = reg
            .producers_of(&tag("image"))
            .iter()
            .map(|d| d.id.as_str())
            .collect();
        assert!(producers.contains(&"cropper"));
        assert!(!producers.contains(&"detector"));
    }

    #[test]
    fn converters_returns_components_with_both_from_and_to() {
        let mut reg = ComponentRegistry::new();
        reg.insert(desc(
            "image-to-tensor",
            vec![tag("image")],
            vec![tag("tensor")],
            vec![],
        ));
        reg.insert(desc(
            "detector",
            vec![tag("image")],
            vec![tag("detection-list")],
            vec![],
        ));
        let hits = reg.converters(&tag("image"), &tag("tensor"));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.id, "image-to-tensor");
    }

    #[test]
    fn implementations_of_matches_exports() {
        let mut reg = ComponentRegistry::new();
        reg.insert(desc(
            "detector-v1",
            vec![tag("image")],
            vec![tag("detection-list")],
            vec![iref("detect")],
        ));
        reg.insert(desc(
            "cropper",
            vec![tag("image"), tag("bounding-box")],
            vec![tag("image")],
            vec![iref("crop")],
        ));
        let impls = reg.implementations_of(&iref("detect"));
        assert_eq!(impls.len(), 1);
        assert_eq!(impls[0].id, "detector-v1");
    }

    #[test]
    fn executable_in_gates_target_and_features_and_caps() {
        let mut reg = ComponentRegistry::new();
        // Component that needs webgpu + camera capability.
        let mut c = desc(
            "webcam-detector",
            vec![tag("image")],
            vec![tag("detection-list")],
            vec![iref("detect")],
        );
        c.implementation.required_features = vec!["webgpu".into()];
        c.capabilities = vec!["host:camera@1.0.0".into()];
        reg.insert(c);

        // Restrictive env: no webgpu.
        let env = Environment::permissive().with_target("wasm32-wasip2");
        assert!(reg.executable_in(&env).is_empty());

        // Add webgpu but not the capability.
        let env = env.with_feature("webgpu");
        assert!(reg.executable_in(&env).is_empty());

        // Grant the capability.
        let env = env.grant("host:camera@1.0.0");
        assert_eq!(reg.executable_in(&env).len(), 1);
    }

    #[test]
    fn empty_target_is_treated_as_wildcard() {
        // A descriptor with no target set (empty string) should
        // execute anywhere target-wise, matching the "unknown /
        // untargeted" fallback.
        let mut reg = ComponentRegistry::new();
        let mut c = desc(
            "no-target",
            vec![tag("image")],
            vec![],
            vec![],
        );
        c.implementation.target = String::new();
        reg.insert(c);

        let env = Environment::default();
        assert_eq!(reg.executable_in(&env).len(), 1);
    }
}
