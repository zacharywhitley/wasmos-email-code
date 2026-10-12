//! Registry-to-implementer mapping for the Cognition capability
//! API.
//!
//! The shipped
//! [`cognition_capability_api::registry::Registry`] holds
//! `ModelDescriptor`s and resolves capability queries into
//! `CapabilityMatch<'_>` (descriptor + matching capability).
//! It does not track the concrete `dyn Cognition` implementer
//! that satisfies a given `(id, revision)`.
//!
//! [`AdapterRegistry`] closes that gap: register a `(descriptor,
//! adapter)` pair, query by capability + input modality, get
//! back the adapters ready to invoke.  The `dyn Cognition`
//! trait is object-safe (spec §27) so both the shipped
//! adapters (`cognition-capability-adapter-{embed-composed,
//! embed-llama-cpp, detect-composed, classify-wasi-nn,
//! generate-llama-cpp, transform-whisper}`) and any
//! third-party impl plug in identically.
//!
//! # Example
//!
//! ```no_run
//! use std::sync::Arc;
//! use cognition_capability_api::{
//!     descriptor::ModelDescriptor,
//!     operation::{Modality, Operation},
//!     registry::CapabilityQuery,
//!     Cognition,
//! };
//! use cognition_capability_adapter_registry::AdapterRegistry;
//!
//! # fn demo(
//! #     desc: ModelDescriptor,
//! #     adapter: Arc<dyn Cognition + Send + Sync>,
//! # ) {
//! let mut reg = AdapterRegistry::new();
//! reg.register(desc, adapter);
//!
//! for hit in reg.resolve(&CapabilityQuery {
//!     operation: Operation::Embed,
//!     input_modality: Some(Modality::Text),
//! }) {
//!     // `hit.adapter` is `&Arc<dyn Cognition + ...>` — call the
//!     // trait method rather than reading it as a field.
//!     let _ = &hit.adapter;
//! }
//! # }
//! ```

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::collections::HashMap;
use std::sync::Arc;

use cognition_capability_api::{
    descriptor::ModelDescriptor,
    registry::{CapabilityQuery, Registry, RegistryKey},
    Cognition,
};

/// Registry that pairs `ModelDescriptor`s with concrete
/// `dyn Cognition` implementers.
///
/// Wraps the shipped
/// [`cognition_capability_api::registry::Registry`] and layers a
/// parallel map keyed by `(id, revision)`.  Insertion order in
/// the underlying descriptor registry drives resolve output
/// order (matches spec §20's determinism guarantee).
pub struct AdapterRegistry {
    descriptors: Registry,
    adapters: HashMap<RegistryKey, Arc<dyn Cognition + Send + Sync>>,
}

impl std::fmt::Debug for AdapterRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdapterRegistry")
            .field("descriptors", &self.descriptors)
            .field("adapters", &format!("<{} adapters>", self.adapters.len()))
            .finish()
    }
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// One resolved candidate — descriptor + capability + the
/// concrete adapter to invoke.
pub struct ResolvedAdapter<'a> {
    /// The registered descriptor.
    pub descriptor: &'a ModelDescriptor,
    /// The capability that matched the query.
    pub capability: &'a cognition_capability_api::descriptor::CapabilityDescriptor,
    /// Adapter to call — clone the `Arc` to hold across the
    /// resolve borrow.
    pub adapter: Arc<dyn Cognition + Send + Sync>,
}

impl std::fmt::Debug for ResolvedAdapter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedAdapter")
            .field("descriptor.id", &self.descriptor.id)
            .field("descriptor.revision", &self.descriptor.revision)
            .field("capability.operation", &self.capability.operation)
            .field("adapter", &"<dyn Cognition>")
            .finish()
    }
}

impl AdapterRegistry {
    /// Empty registry.
    pub fn new() -> Self {
        Self {
            descriptors: Registry::new(),
            adapters: HashMap::new(),
        }
    }

    /// Register a `(descriptor, adapter)` pair.  Re-registering
    /// the same `(id, revision)` replaces both the descriptor
    /// AND the adapter.
    pub fn register(
        &mut self,
        descriptor: ModelDescriptor,
        adapter: Arc<dyn Cognition + Send + Sync>,
    ) {
        let key = RegistryKey::from_descriptor(&descriptor);
        self.descriptors.register(descriptor);
        self.adapters.insert(key, adapter);
    }

    /// Number of registered pairs.
    pub fn len(&self) -> usize {
        self.descriptors.len()
    }

    /// `true` when no pairs are registered.
    pub fn is_empty(&self) -> bool {
        self.descriptors.is_empty()
    }

    /// Look up by exact `(id, revision)`.  Returns both the
    /// descriptor and its adapter — `None` when the key isn't
    /// registered.
    pub fn get(
        &self,
        id: &str,
        revision: &str,
    ) -> Option<(&ModelDescriptor, Arc<dyn Cognition + Send + Sync>)> {
        let descriptor = self.descriptors.get(id, revision)?;
        let adapter = self
            .adapters
            .get(&RegistryKey::new(id, revision))
            .cloned()?;
        Some((descriptor, adapter))
    }

    /// Return every `(descriptor, capability, adapter)` triple
    /// matching the query.  Insertion order is preserved.  A
    /// missing adapter for a descriptor (should not happen when
    /// callers use [`Self::register`] exclusively) is silently
    /// skipped — the descriptor stays in the underlying
    /// `Registry` but the caller can't invoke it.
    pub fn resolve(&self, query: &CapabilityQuery) -> Vec<ResolvedAdapter<'_>> {
        self.descriptors
            .resolve(query)
            .into_iter()
            .filter_map(|hit| {
                let key = RegistryKey::from_descriptor(hit.descriptor);
                self.adapters
                    .get(&key)
                    .cloned()
                    .map(|adapter| ResolvedAdapter {
                        descriptor: hit.descriptor,
                        capability: hit.capability,
                        adapter,
                    })
            })
            .collect()
    }

    /// Borrow the underlying descriptor registry for callers who
    /// want to run non-implementer queries.
    pub fn descriptors(&self) -> &Registry {
        &self.descriptors
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        descriptor::{
            CapabilityDescriptor, InputDescriptor, ModelArtifact, OutputDescriptor, Precision,
        },
        operation::{Modality, Operation},
        request::EmbedRequest,
        result::{Embedding, EmbeddingSpace, Normalization},
        value::{Buffer, Tensor},
        CapabilityError, Result as CapResult,
    };

    struct FakeCognition {
        vector: Vec<f32>,
        space: EmbeddingSpace,
    }

    impl Cognition for FakeCognition {
        fn embed(&self, _req: EmbedRequest) -> CapResult<Embedding> {
            let mut bytes = Vec::with_capacity(self.vector.len() * 4);
            for f in &self.vector {
                bytes.extend_from_slice(&f.to_le_bytes());
            }
            Ok(Embedding {
                vector: Tensor {
                    data: Buffer::from_vec(bytes),
                    dtype: "f32".into(),
                    shape: vec![self.vector.len() as u64],
                },
                space: self.space.clone(),
            })
        }
    }

    fn descriptor(id: &str, revision: &str, op: Operation, input: Modality) -> ModelDescriptor {
        use cognition_capability_api::descriptor::{
            ArtifactFormat, ArtifactLocation, Digest, ParameterSchema,
        };
        ModelDescriptor {
            id: id.into(),
            revision: revision.into(),
            capabilities: vec![CapabilityDescriptor {
                operation: op,
                inputs: vec![InputDescriptor {
                    name: "input".into(),
                    modality: input,
                    formats: vec![],
                    optional: false,
                }],
                outputs: vec![OutputDescriptor {
                    name: "output".into(),
                    kind: "text".into(),
                    metadata: Default::default(),
                }],
                parameters: ParameterSchema::default(),
                semantics: Default::default(),
            }],
            artifacts: vec![ModelArtifact {
                format: ArtifactFormat::Onnx,
                precision: Precision::Fp32,
                quantization: None,
                location: ArtifactLocation::File {
                    path: "model.onnx".into(),
                },
                requirements: Default::default(),
                checksum: Digest {
                    algorithm: "sha256".into(),
                    value: "aa".into(),
                },
            }],
            metadata: Default::default(),
            requirements: Default::default(),
            provenance: Default::default(),
        }
    }

    fn space() -> EmbeddingSpace {
        EmbeddingSpace {
            model: "teg:model/t".into(),
            revision: "r".into(),
            dimension: 3,
            normalization: Normalization::L2,
        }
    }

    fn adapter(vector: Vec<f32>) -> Arc<dyn Cognition + Send + Sync> {
        Arc::new(FakeCognition { vector, space: space() })
    }

    #[test]
    fn empty_registry_len_is_zero() {
        let r = AdapterRegistry::new();
        assert_eq!(r.len(), 0);
        assert!(r.is_empty());
    }

    #[test]
    fn register_stores_pair() {
        let mut r = AdapterRegistry::new();
        let d = descriptor("teg:model/x", "r1", Operation::Embed, Modality::Text);
        r.register(d, adapter(vec![0.0, 1.0, 0.0]));
        assert_eq!(r.len(), 1);
        assert!(!r.is_empty());
    }

    #[test]
    fn get_returns_pair_by_key() {
        let mut r = AdapterRegistry::new();
        let d = descriptor("teg:model/x", "r1", Operation::Embed, Modality::Text);
        r.register(d, adapter(vec![0.1, 0.2, 0.3]));
        let (desc, adap) = r.get("teg:model/x", "r1").unwrap();
        assert_eq!(desc.id, "teg:model/x");
        let out = adap
            .embed(EmbedRequest {
                input: cognition_capability_api::value::Value::Text(
                    cognition_capability_api::value::Text {
                        content: "hi".into(),
                        language: None,
                    },
                ),
                model: None,
                options: Default::default(),
                space: None,
            })
            .unwrap();
        assert_eq!(out.vector.shape, vec![3]);
    }

    #[test]
    fn get_returns_none_for_missing_key() {
        let r = AdapterRegistry::new();
        assert!(r.get("teg:model/x", "r1").is_none());
    }

    #[test]
    fn resolve_returns_matching_adapters_in_insertion_order() {
        let mut r = AdapterRegistry::new();
        r.register(
            descriptor("teg:model/a", "r", Operation::Embed, Modality::Text),
            adapter(vec![1.0, 0.0, 0.0]),
        );
        r.register(
            descriptor("teg:model/b", "r", Operation::Embed, Modality::Text),
            adapter(vec![0.0, 1.0, 0.0]),
        );
        // A different op — shouldn't match Embed queries.
        r.register(
            descriptor("teg:model/c", "r", Operation::Classify, Modality::Image),
            adapter(vec![0.0, 0.0, 1.0]),
        );

        let hits = r.resolve(&CapabilityQuery {
            operation: Operation::Embed,
            input_modality: Some(Modality::Text),
        });
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].descriptor.id, "teg:model/a");
        assert_eq!(hits[1].descriptor.id, "teg:model/b");
    }

    #[test]
    fn resolve_filters_by_input_modality() {
        let mut r = AdapterRegistry::new();
        r.register(
            descriptor("teg:model/text", "r", Operation::Embed, Modality::Text),
            adapter(vec![1.0, 0.0, 0.0]),
        );
        r.register(
            descriptor("teg:model/image", "r", Operation::Embed, Modality::Image),
            adapter(vec![0.0, 1.0, 0.0]),
        );

        let text_hits = r.resolve(&CapabilityQuery {
            operation: Operation::Embed,
            input_modality: Some(Modality::Text),
        });
        assert_eq!(text_hits.len(), 1);
        assert_eq!(text_hits[0].descriptor.id, "teg:model/text");

        let image_hits = r.resolve(&CapabilityQuery {
            operation: Operation::Embed,
            input_modality: Some(Modality::Image),
        });
        assert_eq!(image_hits.len(), 1);
        assert_eq!(image_hits[0].descriptor.id, "teg:model/image");
    }

    #[test]
    fn resolve_without_modality_returns_all_ops() {
        let mut r = AdapterRegistry::new();
        r.register(
            descriptor("teg:model/text", "r", Operation::Embed, Modality::Text),
            adapter(vec![1.0, 0.0, 0.0]),
        );
        r.register(
            descriptor("teg:model/image", "r", Operation::Embed, Modality::Image),
            adapter(vec![0.0, 1.0, 0.0]),
        );

        let hits = r.resolve(&CapabilityQuery {
            operation: Operation::Embed,
            input_modality: None,
        });
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn re_registering_same_key_replaces_pair() {
        let mut r = AdapterRegistry::new();
        r.register(
            descriptor("teg:model/x", "r", Operation::Embed, Modality::Text),
            adapter(vec![1.0, 0.0, 0.0]),
        );
        // Replace with a different vector.
        r.register(
            descriptor("teg:model/x", "r", Operation::Embed, Modality::Text),
            adapter(vec![9.9, 8.8, 7.7]),
        );
        assert_eq!(r.len(), 1);
        let (_, adap) = r.get("teg:model/x", "r").unwrap();
        let out = adap
            .embed(EmbedRequest {
                input: cognition_capability_api::value::Value::Text(
                    cognition_capability_api::value::Text {
                        content: "x".into(),
                        language: None,
                    },
                ),
                model: None,
                options: Default::default(),
                space: None,
            })
            .unwrap();
        // Verify replacement stuck by decoding the vector.
        let bytes = out.vector.data.as_bytes().unwrap();
        let first = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        assert!((first - 9.9).abs() < 1e-3, "got {first}");
    }

    #[test]
    fn descriptors_borrow_exposes_underlying_registry() {
        let mut r = AdapterRegistry::new();
        r.register(
            descriptor("teg:model/x", "r", Operation::Embed, Modality::Text),
            adapter(vec![1.0]),
        );
        assert_eq!(r.descriptors().len(), 1);
        assert!(r.descriptors().get("teg:model/x", "r").is_some());
    }

    #[test]
    fn resolve_returns_adapter_ready_to_invoke() {
        let mut r = AdapterRegistry::new();
        r.register(
            descriptor("teg:model/x", "r", Operation::Embed, Modality::Text),
            adapter(vec![0.5, 0.6, 0.7]),
        );
        let hits = r.resolve(&CapabilityQuery {
            operation: Operation::Embed,
            input_modality: Some(Modality::Text),
        });
        assert_eq!(hits.len(), 1);
        let out = hits[0]
            .adapter
            .embed(EmbedRequest {
                input: cognition_capability_api::value::Value::Text(
                    cognition_capability_api::value::Text {
                        content: "hi".into(),
                        language: None,
                    },
                ),
                model: None,
                options: Default::default(),
                space: None,
            })
            .unwrap();
        assert_eq!(out.vector.shape, vec![3]);
    }

    #[test]
    fn missing_adapter_for_descriptor_is_silently_skipped() {
        // Constructed via direct field access — bypasses register()
        // to simulate a caller who touched the internal state
        // (shouldn't happen in practice, but the resolve path must
        // not panic).
        let mut r = AdapterRegistry::new();
        let desc = descriptor("teg:model/orphan", "r", Operation::Embed, Modality::Text);
        r.descriptors.register(desc);
        // No adapter for the key.
        let hits = r.resolve(&CapabilityQuery {
            operation: Operation::Embed,
            input_modality: Some(Modality::Text),
        });
        assert!(hits.is_empty());
    }

    #[test]
    fn adapter_error_still_propagates_through_arc() {
        struct Fail;
        impl Cognition for Fail {
            fn embed(&self, _req: EmbedRequest) -> CapResult<Embedding> {
                Err(CapabilityError::Runtime("boom".into()))
            }
        }
        let mut r = AdapterRegistry::new();
        r.register(
            descriptor("teg:model/x", "r", Operation::Embed, Modality::Text),
            Arc::new(Fail),
        );
        let (_, adap) = r.get("teg:model/x", "r").unwrap();
        let err = adap
            .embed(EmbedRequest {
                input: cognition_capability_api::value::Value::Text(
                    cognition_capability_api::value::Text {
                        content: "x".into(),
                        language: None,
                    },
                ),
                model: None,
                options: Default::default(),
                space: None,
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Runtime(_)));
    }
}
