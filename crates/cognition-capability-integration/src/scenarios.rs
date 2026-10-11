//! Scenario builders — one function per typical multi-adapter
//! composition, returning a fully-wired `AdapterRegistry` a
//! caller can hand to any of the shipped pipeline executors.
//!
//! Every scenario uses the fakes in [`crate::fakes`], so the
//! wiring pattern is what's exposed — not the underlying
//! inference.

use cognition_capability_adapter_registry::AdapterRegistry;
use cognition_capability_api::{
    descriptor::{
        ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest, InputDescriptor,
        ModelArtifact, ModelDescriptor, OutputDescriptor, ParameterSchema, Precision,
    },
    operation::{Modality, Operation},
    Cognition,
};
use std::sync::Arc;

/// Compact `ModelDescriptor` builder — every scenario uses the
/// same shell, only the (id, revision, op) varies.
pub fn model_descriptor(id: &str, revision: &str, op: Operation) -> ModelDescriptor {
    let modality = default_input_modality(op);
    ModelDescriptor {
        id: id.into(),
        revision: revision.into(),
        capabilities: vec![CapabilityDescriptor {
            operation: op,
            inputs: vec![InputDescriptor {
                name: "input".into(),
                modality,
                formats: vec![],
                optional: false,
            }],
            outputs: vec![OutputDescriptor {
                name: "output".into(),
                kind: "value".into(),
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
                path: "m".into(),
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

fn default_input_modality(op: Operation) -> Modality {
    match op {
        Operation::Embed | Operation::Generate | Operation::Extract => Modality::Text,
        Operation::Classify | Operation::Detect | Operation::Segment | Operation::Track => {
            Modality::Image
        }
        _ => Modality::Text,
    }
}

/// Register an adapter under a fresh model descriptor.
pub fn register(
    registry: &mut AdapterRegistry,
    id: &str,
    revision: &str,
    op: Operation,
    adapter: Arc<dyn Cognition + Send + Sync>,
) {
    registry.register(model_descriptor(id, revision, op), adapter);
}

// ── 2026-09-28 scenario builders for the new detect/embed adapters ─
//
// Each helper constructs a registry-ready adapter against the
// adapter's public `StubBackend`, so a downstream harness gets a
// discoverable, deterministic wiring for the new capability
// without pulling ORT + a model bundle from disk.  Real backends
// are feature-gated inside each adapter crate; when a caller
// enables the `ort-native` feature there, `Arc::new(...)` swaps
// in that backend at the same call site.

/// Register a `PanopticDetectAdapter` against the COCO Panoptic
/// 133-category map, backed by the caller-supplied stub
/// detections.
pub fn register_panoptic_detect(
    registry: &mut AdapterRegistry,
    id: &str,
    revision: &str,
    stub_detections: Vec<
        cognition_capability_adapter_detect_panoptic::RawPanopticDetection,
    >,
) {
    let adapter = cognition_capability_adapter_detect_panoptic::PanopticDetectAdapter::with_coco_panoptic(
        Box::new(cognition_capability_adapter_detect_panoptic::StubBackend::detections(stub_detections)),
    );
    register(registry, id, revision, Operation::Detect, Arc::new(adapter));
}

/// Register a `Dinov2EmbedAdapter` against the dinov2-small
/// (384-dim) embedding space with a zero-filled stub embedding.
pub fn register_dinov2_embed_small(
    registry: &mut AdapterRegistry,
    id: &str,
    revision: &str,
) {
    let space = cognition_capability_adapter_embed_dinov2::dinov2_small_space(revision.into());
    let adapter = cognition_capability_adapter_embed_dinov2::Dinov2EmbedAdapter::new(
        Box::new(cognition_capability_adapter_embed_dinov2::StubBackend::zeros(384)),
        space,
    );
    register(registry, id, revision, Operation::Embed, Arc::new(adapter));
}

/// Register an `OpenVocabDetectAdapter` (YOLO-World shape) with
/// the caller-supplied stub detections; the caller supplies the
/// prompt labels at invocation time through
/// `InvocationOptions.parameters["labels"]`.
pub fn register_open_vocab_detect(
    registry: &mut AdapterRegistry,
    id: &str,
    revision: &str,
    stub_detections: Vec<
        cognition_capability_adapter_detect_open_vocab::RawOpenVocabDetection,
    >,
) {
    let adapter = cognition_capability_adapter_detect_open_vocab::OpenVocabDetectAdapter::new(
        Box::new(cognition_capability_adapter_detect_open_vocab::StubBackend::detections(stub_detections)),
    );
    register(registry, id, revision, Operation::Detect, Arc::new(adapter));
}
