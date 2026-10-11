//! Minimal in-memory model registry — spec §20 first slice.
//!
//! Holds a set of [`crate::descriptor::ModelDescriptor`]s and
//! offers name-lookup + capability-driven candidate resolution.
//! No policy layer yet (device, memory, latency); no execution
//! layer at all.  The resolver + planner from spec §20 arrive in
//! phase 4 on top of this crate's types.
//!
//! # What this covers
//!
//! * `register` — add a descriptor to the registry.  Later
//!   registrations of the same `id + revision` REPLACE earlier
//!   ones so callers can hot-swap fixtures.
//! * `get` — fetch by `(id, revision)`.
//! * `resolve` — return descriptors matching a capability query
//!   (operation + optional input modality).  Purely
//!   type-declaration-based; no ranking, no policy, no device
//!   check.
//!
//! # What's deliberately absent
//!
//! * No priority / provider chaining.  A phase-4
//!   `CapabilityResolver` will layer priority + device +
//!   memory / latency policy above this registry.
//! * No thread-safety story — the registry is `!Sync` today.
//!   Phase 4 wraps it in `Arc<RwLock<_>>` where needed.
//! * No persistence — descriptors live only in memory.
//!   Serialization goes through the descriptor's `serde` impl.

use std::collections::HashMap;

use crate::{
    descriptor::{CapabilityDescriptor, ModelDescriptor},
    operation::{Modality, Operation},
};

/// Compound key used to index the registry.  Two models with the
/// same `id` but different `revision` are distinct — spec §16
/// convention.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RegistryKey {
    /// Model identifier (`teg:` TRI or catalog-local id).
    pub id: String,
    /// Immutable revision pin.
    pub revision: String,
}

impl RegistryKey {
    /// Constructor.
    pub fn new(id: impl Into<String>, revision: impl Into<String>) -> Self {
        RegistryKey {
            id: id.into(),
            revision: revision.into(),
        }
    }

    /// Build the key from an existing descriptor.
    pub fn from_descriptor(d: &ModelDescriptor) -> Self {
        RegistryKey {
            id: d.id.clone(),
            revision: d.revision.clone(),
        }
    }
}

/// Capability query threaded into [`Registry::resolve`].  Callers
/// specify the operation they want and, optionally, the input
/// modality — the registry filters candidates whose declared
/// signature satisfies both constraints.
///
/// Later phases will grow this with output-type constraints,
/// dimension pins for embedding spaces, device policy, etc.
/// Kept minimal here so the type surface stabilizes before adding
/// filters.
#[derive(Debug, Clone)]
pub struct CapabilityQuery {
    /// Required operation.
    pub operation: Operation,
    /// Optional first-input modality filter.  When set, the
    /// registry only returns descriptors whose first input slot
    /// accepts this modality.
    pub input_modality: Option<Modality>,
}

impl CapabilityQuery {
    /// Constructor — operation only, no modality filter.
    pub fn for_op(operation: Operation) -> Self {
        CapabilityQuery {
            operation,
            input_modality: None,
        }
    }

    /// Chainable builder — pin the first-input modality.
    #[must_use]
    pub fn with_modality(mut self, m: Modality) -> Self {
        self.input_modality = Some(m);
        self
    }
}

/// A resolver match — the descriptor + which specific capability
/// on the descriptor matched.  Callers walk the returned slice in
/// registration order (no priority ranking yet).
#[derive(Debug, Clone)]
pub struct CapabilityMatch<'a> {
    /// The model descriptor.
    pub descriptor: &'a ModelDescriptor,
    /// The matching capability on that descriptor.  A model may
    /// declare several capabilities; this pinpoints the one that
    /// satisfied the query.
    pub capability: &'a CapabilityDescriptor,
}

/// Minimal in-memory registry.
#[derive(Debug, Default)]
pub struct Registry {
    /// Model store keyed by `(id, revision)`.
    models: HashMap<RegistryKey, ModelDescriptor>,
    /// Insertion order tracker for deterministic `resolve` output.
    order: Vec<RegistryKey>,
}

impl Registry {
    /// Empty registry.
    pub fn new() -> Self {
        Registry::default()
    }

    /// Register a descriptor.  If a descriptor with the same
    /// `(id, revision)` already exists, it is replaced and the
    /// original's insertion order is preserved.
    pub fn register(&mut self, descriptor: ModelDescriptor) {
        let key = RegistryKey::from_descriptor(&descriptor);
        if !self.models.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.models.insert(key, descriptor);
    }

    /// Number of registered descriptors.
    pub fn len(&self) -> usize {
        self.models.len()
    }

    /// `true` when no descriptors are registered.
    pub fn is_empty(&self) -> bool {
        self.models.is_empty()
    }

    /// Look up a descriptor by exact `(id, revision)`.
    pub fn get(&self, id: &str, revision: &str) -> Option<&ModelDescriptor> {
        let key = RegistryKey::new(id, revision);
        self.models.get(&key)
    }

    /// Look up all descriptors matching an id, regardless of
    /// revision.  Useful for "give me the latest" / "give me any
    /// revision" flows.  Order is insertion order.
    pub fn get_by_id<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a ModelDescriptor> {
        self.order
            .iter()
            .filter_map(move |k| {
                if k.id == id {
                    self.models.get(k)
                } else {
                    None
                }
            })
    }

    /// Iterator over every registered descriptor in insertion
    /// order.
    pub fn iter(&self) -> impl Iterator<Item = &ModelDescriptor> {
        self.order.iter().filter_map(|k| self.models.get(k))
    }

    /// Return every descriptor whose declared capabilities satisfy
    /// the query.  Order is insertion order; no ranking or policy
    /// layer.
    pub fn resolve(&self, query: &CapabilityQuery) -> Vec<CapabilityMatch<'_>> {
        let mut hits: Vec<CapabilityMatch<'_>> = Vec::new();
        for descriptor in self.iter() {
            for capability in descriptor.capabilities_for(query.operation) {
                if let Some(required) = &query.input_modality {
                    // Signature must have a first input slot; that
                    // slot's modality must equal the required
                    // modality (or the required modality's Core
                    // arm — Extension modalities compare by wire
                    // name).
                    let first = capability.inputs.first();
                    let matches = first
                        .map(|i| &i.modality == required)
                        .unwrap_or(false);
                    if !matches {
                        continue;
                    }
                }
                hits.push(CapabilityMatch {
                    descriptor,
                    capability,
                });
            }
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        descriptor::{
            ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest, InputDescriptor,
            ModelArtifact, OutputDescriptor, Precision,
        },
        operation::Modality,
    };

    fn detector(id: &str, rev: &str, modality: Modality) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            revision: rev.into(),
            capabilities: vec![CapabilityDescriptor {
                operation: Operation::Detect,
                inputs: vec![InputDescriptor {
                    name: "input".into(),
                    modality,
                    formats: Vec::new(),
                    optional: false,
                }],
                outputs: vec![OutputDescriptor {
                    name: "detections".into(),
                    kind: "detection".into(),
                    metadata: serde_json::Map::new(),
                }],
                parameters: Default::default(),
                semantics: Default::default(),
            }],
            artifacts: vec![ModelArtifact {
                format: ArtifactFormat::Onnx,
                location: ArtifactLocation::File {
                    path: format!("/models/{id}.onnx"),
                },
                precision: Precision::Fp32,
                quantization: None,
                requirements: Default::default(),
                checksum: Digest {
                    algorithm: "sha256".into(),
                    value: "deadbeef".into(),
                },
            }],
            metadata: Default::default(),
            requirements: Default::default(),
            provenance: Default::default(),
        }
    }

    #[test]
    fn empty_registry_has_no_matches() {
        let reg = Registry::new();
        assert!(reg.is_empty());
        assert_eq!(
            reg.resolve(&CapabilityQuery::for_op(Operation::Detect)).len(),
            0
        );
    }

    #[test]
    fn register_then_get_round_trips() {
        let mut reg = Registry::new();
        let d = detector("teg:model/detr", "sha256:1", Modality::Image);
        reg.register(d.clone());
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.get("teg:model/detr", "sha256:1"), Some(&d));
        assert!(reg.get("teg:model/detr", "sha256:2").is_none());
    }

    #[test]
    fn re_register_replaces_and_preserves_order() {
        let mut reg = Registry::new();
        let d = detector("teg:model/detr", "sha256:1", Modality::Image);
        reg.register(d);
        // Replace with a modified version at the same key.
        let mut d2 = detector("teg:model/detr", "sha256:1", Modality::Image);
        d2.metadata.display_name = Some("DETR v2".into());
        reg.register(d2.clone());
        // Still one entry; the stored descriptor is the new one.
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.get("teg:model/detr", "sha256:1"), Some(&d2));
    }

    #[test]
    fn resolve_returns_operation_matches_in_insertion_order() {
        let mut reg = Registry::new();
        reg.register(detector("model-a", "1", Modality::Image));
        reg.register(detector("model-b", "1", Modality::Image));
        reg.register(detector("model-c", "1", Modality::Text));
        let hits = reg.resolve(&CapabilityQuery::for_op(Operation::Detect));
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].descriptor.id, "model-a");
        assert_eq!(hits[1].descriptor.id, "model-b");
        assert_eq!(hits[2].descriptor.id, "model-c");
    }

    #[test]
    fn resolve_with_modality_filters_by_first_input_slot() {
        let mut reg = Registry::new();
        reg.register(detector("image-detector", "1", Modality::Image));
        reg.register(detector("text-detector", "1", Modality::Text));
        let hits = reg
            .resolve(&CapabilityQuery::for_op(Operation::Detect).with_modality(Modality::Text));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].descriptor.id, "text-detector");
    }

    #[test]
    fn get_by_id_returns_every_revision_of_that_id() {
        let mut reg = Registry::new();
        reg.register(detector("model", "1", Modality::Image));
        reg.register(detector("model", "2", Modality::Image));
        reg.register(detector("other", "1", Modality::Image));
        let revs: Vec<&str> = reg
            .get_by_id("model")
            .map(|d| d.revision.as_str())
            .collect();
        assert_eq!(revs, vec!["1", "2"]);
    }

    #[test]
    fn iter_preserves_insertion_order_across_replacements() {
        let mut reg = Registry::new();
        reg.register(detector("first", "1", Modality::Image));
        reg.register(detector("second", "1", Modality::Image));
        // Replace `first` at the same key — its insertion slot
        // shouldn't move.
        let mut replacement = detector("first", "1", Modality::Text);
        replacement.metadata.display_name = Some("first v2".into());
        reg.register(replacement);
        let ids: Vec<&str> = reg.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, vec!["first", "second"]);
    }
}
