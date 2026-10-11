//! Hugging Face catalog adapter — spec §29.
//!
//! Turns HF `pipeline_tag` + `config.json` + model-card metadata
//! into a Cognition [`ModelDescriptor`].  HF terminology stays
//! inside this module; the descriptor coming out is source-
//! agnostic.
//!
//! # Not implemented in Phase 3
//!
//! * Live HF Hub API fetches — this module currently exposes
//!   `HfPipelineTagMap` + `HuggingFaceAdapter::descriptor_from`
//!   as pure functions that consume a caller-supplied
//!   `HuggingFaceModel` DTO.  A network-fetching `HuggingFaceCatalog`
//!   implementor is out of scope for the type-system landing;
//!   arrives in phase 4 alongside the resolver.
//! * Model-card parsing beyond `pipeline_tag`.  Rich card metadata
//!   (license, dataset, evaluation results) can land as it's
//!   needed.
//!
//! The mapping table is the spec's §15 verbatim, encoded as a
//! constant so callers get a deterministic wire.  Additions to the
//! table go at the end so downstream ordinal-based clients don't
//! drift.

use crate::descriptor::{
    ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest, InputDescriptor,
    ModelArtifact, ModelDescriptor, ModelMetadata, OutputDescriptor, Precision, Provenance,
    SemanticMetadata,
};
use crate::operation::{Modality, Operation};
use crate::{CapabilityError, Result};

/// One entry in the HF `pipeline_tag` → Cognition mapping —
/// spec §15 table.  Names use HF's wire strings (kebab-case).
///
/// Not `Copy` — [`Modality::Extension`] carries a `String`, and
/// `Option<Modality>` inherits that.  Table entries only use core
/// modalities today, so cloning is cheap in practice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HfTaskMapping {
    /// HF `pipeline_tag` string.
    pub pipeline_tag: &'static str,
    /// Cognition operation this task maps onto.
    pub operation: Operation,
    /// Suggested input modality.  Some HF tasks split by input
    /// type (`image-classification` vs `text-classification`);
    /// this field pins that at translation time.  When `None`
    /// the caller supplies the modality separately.
    pub input_modality: Option<Modality>,
    /// Suggested output kind wire tag — the string that lands in
    /// [`OutputDescriptor::kind`].  Sub-typing distinctions from
    /// the spec (`detection` vs `detection.keypoints`) live here.
    pub output_kind: &'static str,
}

/// Compile-time mapping table — spec §15 verbatim.  Kept as a
/// const slice so callers can search / iterate deterministically
/// without allocating.
///
/// Order is the spec's table order.  Adding a new HF task goes at
/// the END so ordinal-based clients (unlikely but possible) don't
/// drift.
pub const HF_TASK_MAP: &[HfTaskMapping] = &[
    // ── Classification family ───────────────────────────
    task("image-classification",              Operation::Classify, Some(Modality::Image),  "classification"),
    task("video-classification",              Operation::Classify, Some(Modality::Video),  "classification"),
    task("audio-classification",              Operation::Classify, Some(Modality::Audio),  "classification"),
    task("text-classification",               Operation::Classify, Some(Modality::Text),   "classification"),
    task("tabular-classification",            Operation::Classify, Some(Modality::Table),  "classification"),
    task("zero-shot-classification",          Operation::Classify, Some(Modality::Text),   "classification.zero-shot"),
    task("zero-shot-image-classification",    Operation::Classify, Some(Modality::Image),  "classification.zero-shot"),
    // ── Detection family ───────────────────────────
    task("object-detection",                  Operation::Detect,   Some(Modality::Image),  "detection.box2d"),
    task("zero-shot-object-detection",        Operation::Detect,   Some(Modality::Image),  "detection.box2d.zero-shot"),
    task("keypoint-detection",                Operation::Detect,   Some(Modality::Image),  "detection.keypoints"),
    task("token-classification",              Operation::Detect,   Some(Modality::Text),   "detection.span"),
    // ── Segmentation family ───────────────────────────
    task("image-segmentation",                Operation::Segment,  Some(Modality::Image),  "segmentation.2d"),
    task("mask-generation",                   Operation::Segment,  Some(Modality::Image),  "segmentation.2d"),
    // ── Estimation family ───────────────────────────
    task("depth-estimation",                  Operation::Estimate, Some(Modality::Image),  "estimate.field.depth"),
    task("tabular-regression",                Operation::Estimate, Some(Modality::Table),  "estimate.vector"),
    // ── Embedding family ───────────────────────────
    task("feature-extraction",                Operation::Embed,    Some(Modality::Text),   "embedding"),
    task("image-feature-extraction",          Operation::Embed,    Some(Modality::Image),  "embedding"),
    task("sentence-similarity",               Operation::Embed,    Some(Modality::Text),   "embedding.similarity"),
    // ── Ranking / retrieval ───────────────────────────
    task("text-ranking",                      Operation::Rank,     Some(Modality::Text),   "ranked"),
    task("visual-document-retrieval",         Operation::Retrieve, Some(Modality::Document),"retrieval"),
    // ── Extraction family ───────────────────────────
    task("question-answering",                Operation::Extract,  Some(Modality::Text),     "extraction.answer"),
    task("document-question-answering",       Operation::Extract,  Some(Modality::Document), "extraction.answer"),
    task("table-question-answering",          Operation::Extract,  Some(Modality::Table),    "extraction.answer"),
    // ── Generation family (unimodal) ───────────────────
    task("text-generation",                   Operation::Generate, Some(Modality::Text),   "text"),
    task("text-to-image",                     Operation::Generate, Some(Modality::Text),   "image"),
    task("text-to-video",                     Operation::Generate, Some(Modality::Text),   "video"),
    task("text-to-speech",                    Operation::Generate, Some(Modality::Text),   "audio"),
    task("text-to-audio",                     Operation::Generate, Some(Modality::Text),   "audio"),
    task("text-to-3d",                        Operation::Generate, Some(Modality::Text),   "volume"),
    task("image-to-text",                     Operation::Generate, Some(Modality::Image),  "text"),
    task("image-to-video",                    Operation::Generate, Some(Modality::Image),  "video"),
    task("image-to-3d",                       Operation::Generate, Some(Modality::Image),  "volume"),
    // ── Generation family (multi-modal context) ──
    // These declare a single modality in the input slot; the
    // multi-input shape lives in the descriptor's inputs vec at
    // adapter time (see `descriptor_from`), NOT in this table.
    task("image-text-to-text",                Operation::Generate, Some(Modality::Image),  "text"),
    task("video-text-to-text",                Operation::Generate, Some(Modality::Video),  "text"),
    task("audio-text-to-text",                Operation::Generate, Some(Modality::Audio),  "text"),
    task("image-text-to-image",               Operation::Generate, Some(Modality::Image),  "image"),
    task("image-text-to-video",               Operation::Generate, Some(Modality::Image),  "video"),
    // ── Transform family ───────────────────────────
    task("image-to-image",                    Operation::Transform, Some(Modality::Image), "image"),
    task("video-to-video",                    Operation::Transform, Some(Modality::Video), "video"),
    task("audio-to-audio",                    Operation::Transform, Some(Modality::Audio), "audio"),
    task("translation",                       Operation::Transform, Some(Modality::Text),  "text"),
    task("summarization",                     Operation::Transform, Some(Modality::Text),  "text"),
    task("automatic-speech-recognition",      Operation::Transform, Some(Modality::Audio), "text"),
    // ── Fill-mask ───────────────────────────
    task("fill-mask",                         Operation::Generate,  Some(Modality::Text),  "text.fill-mask"),
];

/// `const fn` shorthand so the mapping table above stays readable.
const fn task(
    pipeline_tag: &'static str,
    operation: Operation,
    input_modality: Option<Modality>,
    output_kind: &'static str,
) -> HfTaskMapping {
    HfTaskMapping {
        pipeline_tag,
        operation,
        input_modality,
        output_kind,
    }
}

/// Look up an HF `pipeline_tag` in [`HF_TASK_MAP`].  Returns
/// `None` if the tag isn't in the table — callers then either
/// use the generic `Cognition::invoke` escape hatch (spec §26)
/// or file a spec §15 addition.
pub fn lookup_pipeline_tag(pipeline_tag: &str) -> Option<HfTaskMapping> {
    HF_TASK_MAP
        .iter()
        .find(|e| e.pipeline_tag == pipeline_tag)
        .cloned()
}

/// HF-shape input DTO — the caller-side view of an HF model's
/// declared metadata.  Consumers of the adapter build this from
/// the HF Hub API response (or a locally-cached snapshot) and
/// hand it to [`HuggingFaceAdapter::descriptor_from`].
///
/// Kept minimal — only the fields the adapter actively consumes
/// today.  Extend as the adapter grows richer HF metadata
/// handling.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HuggingFaceModel {
    /// `<namespace>/<name>` — matches the HF Hub URL path.
    pub id: String,
    /// HF `pipeline_tag` — the task this model advertises.  When
    /// absent, the adapter refuses to synthesize a capability
    /// descriptor and returns [`CapabilityError::NoMatch`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_tag: Option<String>,
    /// Model revision — HF commit hash / branch / tag.  Landed
    /// verbatim into [`ModelDescriptor::revision`] so the
    /// resolver treats different revisions as distinct.
    pub revision: String,
    /// SPDX license identifier from the model card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Human-readable description — first paragraph of the model
    /// card, typically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// HF card tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// URL of the model card for humans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_card_url: Option<String>,
    /// Artifact declarations — one entry per file the caller
    /// wants tracked as an executable representation.  The
    /// adapter turns each into a [`ModelArtifact`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<HuggingFaceArtifact>,
    /// Free-form extra metadata (label set identifier, dataset,
    /// eval results).  Lands into
    /// [`SemanticMetadata::annotations`] verbatim.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One artifact entry inside a [`HuggingFaceModel`].  Corresponds
/// to a specific file the HF repo carries — the adapter uses this
/// to synthesize a [`ModelArtifact`].
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HuggingFaceArtifact {
    /// Path within the HF repo (e.g. `"onnx/model.onnx"`,
    /// `"model.safetensors"`).
    pub path: String,
    /// Format wire tag matching [`ArtifactFormat`] — the adapter
    /// parses `"onnx"` / `"gguf"` / `"tflite"` / `"pte"` /
    /// `"ml-package"` / `"wasm"` / `"tvm"` and passes anything
    /// else through as `ArtifactFormat::Other`.
    pub format: String,
    /// Numeric precision wire tag matching [`Precision`].
    /// Defaults to `fp32` if omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<String>,
    /// Content digest — hex-encoded SHA-256 of the artifact
    /// bytes.  HF exposes this via the LFS layer.
    pub sha256: String,
    /// Byte size — useful for policy checks before download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// The HF adapter — namespaces the translation from
/// [`HuggingFaceModel`] to Cognition's [`ModelDescriptor`].
pub struct HuggingFaceAdapter;

impl HuggingFaceAdapter {
    /// Translate an HF model into a Cognition descriptor.
    ///
    /// The mapping is deterministic:
    ///
    /// * `pipeline_tag` looks up [`HF_TASK_MAP`] to pick the
    ///   [`Operation`] + input modality + output kind for the
    ///   sole synthesized capability.  When the tag isn't in the
    ///   table, returns [`CapabilityError::NoMatch`] — callers
    ///   should either extend the table or use the generic
    ///   `invoke` escape hatch.
    /// * `HuggingFaceArtifact` entries turn into
    ///   [`ModelArtifact`] with `location =
    ///   ArtifactLocation::ContentAddressed{ uri, digest }` where
    ///   `uri = "huggingface://<id>/<revision>/<path>"` and
    ///   `digest = "sha256:<hex>"`.
    /// * Provenance is stamped with
    ///   `catalog = "huggingface"` + `external_id = <hf id>` +
    ///   `importer = "cognition-capability-api/hf/0.1"`.
    /// * Extra metadata lands into
    ///   [`SemanticMetadata::annotations`] verbatim; the special
    ///   key `"task-source"` is set to `"huggingface"`.  Spec §29
    ///   captures per-capability "declared vs inferred vs
    ///   verified" — every capability synthesized here is
    ///   `declared: true` (HF told us) and `verified: false`
    ///   (Cognition hasn't confirmed via a test vector).
    pub fn descriptor_from(model: &HuggingFaceModel) -> Result<ModelDescriptor> {
        let pipeline_tag = model.pipeline_tag.as_deref().ok_or_else(|| {
            CapabilityError::NoMatch(format!(
                "HF model {:?} has no pipeline_tag — cannot synthesize a capability",
                model.id
            ))
        })?;
        let mapping = lookup_pipeline_tag(pipeline_tag).ok_or_else(|| {
            CapabilityError::NoMatch(format!(
                "HF pipeline_tag {:?} not in HF_TASK_MAP; extend the table or route via `invoke`",
                pipeline_tag
            ))
        })?;

        let input_modality = mapping.input_modality.ok_or_else(|| {
            CapabilityError::NoMatch(format!(
                "HF mapping for {:?} has no input modality — the caller must supply one",
                pipeline_tag
            ))
        })?;

        // Single synthesized capability — spec §29 note: the HF
        // pipeline_tag is authoritative for the DECLARED
        // capability, not the verified one.  Downstream layers
        // may add inferred / verified capabilities separately.
        let mut annotations = model.extra.clone();
        annotations.insert(
            "task-source".into(),
            serde_json::Value::String("huggingface".into()),
        );
        annotations.insert(
            "declared".into(),
            serde_json::Value::Bool(true),
        );
        annotations.insert(
            "verified".into(),
            serde_json::Value::Bool(false),
        );

        let capability = CapabilityDescriptor {
            operation: mapping.operation,
            inputs: vec![InputDescriptor {
                name: "input".into(),
                modality: input_modality,
                formats: Vec::new(),
                optional: false,
            }],
            outputs: vec![OutputDescriptor {
                name: "output".into(),
                kind: mapping.output_kind.to_string(),
                metadata: serde_json::Map::new(),
            }],
            parameters: Default::default(),
            semantics: SemanticMetadata { annotations },
        };

        let artifacts: Vec<ModelArtifact> = model
            .artifacts
            .iter()
            .map(|a| ModelArtifact {
                format: parse_artifact_format(&a.format),
                location: ArtifactLocation::ContentAddressed {
                    uri: format!(
                        "huggingface://{id}/{rev}/{path}",
                        id = model.id,
                        rev = model.revision,
                        path = a.path
                    ),
                    digest: format!("sha256:{}", a.sha256),
                },
                precision: parse_precision(a.precision.as_deref().unwrap_or("fp32")),
                quantization: None,
                requirements: Default::default(),
                checksum: Digest {
                    algorithm: "sha256".into(),
                    value: a.sha256.clone(),
                },
            })
            .collect();

        Ok(ModelDescriptor {
            id: format!("teg:model/{}", model.id),
            revision: model.revision.clone(),
            capabilities: vec![capability],
            artifacts,
            metadata: ModelMetadata {
                display_name: Some(model.id.clone()),
                description: model.description.clone(),
                license: model.license.clone(),
                model_card: model.model_card_url.clone(),
                tags: model.tags.clone(),
            },
            requirements: Default::default(),
            provenance: Provenance {
                catalog: Some("huggingface".into()),
                external_id: Some(model.id.clone()),
                acquired_at: None,
                importer: Some("cognition-capability-api/hf/0.1".into()),
            },
        })
    }
}

/// Parse an [`ArtifactFormat`] wire tag.  Unknown tags flow
/// through `ArtifactFormat::Other(_)` — this keeps the adapter
/// robust when HF adds a new format Cognition hasn't seen.
fn parse_artifact_format(tag: &str) -> ArtifactFormat {
    match tag {
        "onnx" => ArtifactFormat::Onnx,
        "gguf" => ArtifactFormat::Gguf,
        "tflite" => ArtifactFormat::Tflite,
        "pte" => ArtifactFormat::Pte,
        "ml-package" | "mlpackage" => ArtifactFormat::MlPackage,
        "wasm" => ArtifactFormat::Wasm,
        "tvm" => ArtifactFormat::Tvm,
        other => ArtifactFormat::Other(other.to_string()),
    }
}

/// Parse a [`Precision`] wire tag.  Unknown tags fall back to
/// `Precision::Mixed` (the most permissive arm).
fn parse_precision(tag: &str) -> Precision {
    match tag {
        "fp32" => Precision::Fp32,
        "fp16" => Precision::Fp16,
        "bf16" => Precision::Bf16,
        "int8" => Precision::Int8,
        "int4" => Precision::Int4,
        _ => Precision::Mixed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hf_task_map_covers_every_operation_family() {
        let mut ops = std::collections::HashSet::new();
        for entry in HF_TASK_MAP {
            ops.insert(entry.operation);
        }
        // Every operation whose HF surface exists should be in
        // the table.  RANK, RETRIEVE, EXTRACT, TRACK come and go
        // in HF's taxonomy; we assert at least the always-live
        // families are present.
        assert!(ops.contains(&Operation::Classify));
        assert!(ops.contains(&Operation::Embed));
        assert!(ops.contains(&Operation::Detect));
        assert!(ops.contains(&Operation::Segment));
        assert!(ops.contains(&Operation::Estimate));
        assert!(ops.contains(&Operation::Generate));
        assert!(ops.contains(&Operation::Transform));
        assert!(ops.contains(&Operation::Rank));
        assert!(ops.contains(&Operation::Retrieve));
        assert!(ops.contains(&Operation::Extract));
    }

    #[test]
    fn hf_task_map_is_deterministic_by_pipeline_tag() {
        // Every pipeline_tag appears exactly once.
        let mut seen = std::collections::HashSet::new();
        for entry in HF_TASK_MAP {
            assert!(
                seen.insert(entry.pipeline_tag),
                "duplicate pipeline_tag {:?} in HF_TASK_MAP",
                entry.pipeline_tag
            );
        }
    }

    #[test]
    fn lookup_pipeline_tag_returns_expected_mappings() {
        let m = lookup_pipeline_tag("object-detection").unwrap();
        assert_eq!(m.operation, Operation::Detect);
        assert_eq!(m.input_modality, Some(Modality::Image));
        assert_eq!(m.output_kind, "detection.box2d");

        let m = lookup_pipeline_tag("automatic-speech-recognition").unwrap();
        assert_eq!(m.operation, Operation::Transform);
        assert_eq!(m.input_modality, Some(Modality::Audio));
        assert_eq!(m.output_kind, "text");

        assert!(lookup_pipeline_tag("not-a-real-hf-task").is_none());
    }

    fn detr_model() -> HuggingFaceModel {
        HuggingFaceModel {
            id: "facebook/detr-resnet-50".into(),
            pipeline_tag: Some("object-detection".into()),
            revision: "sha256:deadbeef".into(),
            license: Some("apache-2.0".into()),
            description: Some("End-to-End Object Detection with Transformers".into()),
            tags: vec!["pytorch".into(), "coco".into()],
            model_card_url: Some(
                "https://huggingface.co/facebook/detr-resnet-50".into(),
            ),
            artifacts: vec![HuggingFaceArtifact {
                path: "pytorch_model.bin".into(),
                format: "onnx".into(), // adapter tolerates the tag either way
                precision: Some("fp32".into()),
                sha256: "abc123".into(),
                size_bytes: Some(166_000_000),
            }],
            extra: Default::default(),
        }
    }

    #[test]
    fn adapter_synthesizes_descriptor_for_known_pipeline_tag() {
        let d = HuggingFaceAdapter::descriptor_from(&detr_model()).unwrap();
        assert_eq!(d.id, "teg:model/facebook/detr-resnet-50");
        assert_eq!(d.revision, "sha256:deadbeef");
        assert_eq!(d.capabilities.len(), 1);
        let cap = &d.capabilities[0];
        assert_eq!(cap.operation, Operation::Detect);
        assert_eq!(cap.inputs[0].modality, Modality::Image);
        assert_eq!(cap.outputs[0].kind, "detection.box2d");
        // Provenance stamp.
        assert_eq!(d.provenance.catalog.as_deref(), Some("huggingface"));
        assert_eq!(
            d.provenance.external_id.as_deref(),
            Some("facebook/detr-resnet-50"),
        );
    }

    #[test]
    fn adapter_stamps_declared_and_verified_flags() {
        let d = HuggingFaceAdapter::descriptor_from(&detr_model()).unwrap();
        let cap = &d.capabilities[0];
        let a = &cap.semantics.annotations;
        assert_eq!(a.get("task-source"), Some(&serde_json::json!("huggingface")));
        assert_eq!(a.get("declared"), Some(&serde_json::json!(true)));
        assert_eq!(a.get("verified"), Some(&serde_json::json!(false)));
    }

    #[test]
    fn adapter_translates_artifact_location_to_hf_uri() {
        let d = HuggingFaceAdapter::descriptor_from(&detr_model()).unwrap();
        assert_eq!(d.artifacts.len(), 1);
        let a = &d.artifacts[0];
        match &a.location {
            ArtifactLocation::ContentAddressed { uri, digest } => {
                assert_eq!(
                    uri,
                    "huggingface://facebook/detr-resnet-50/sha256:deadbeef/pytorch_model.bin"
                );
                assert_eq!(digest, "sha256:abc123");
            }
            other => panic!("expected content-addressed location, got {other:?}"),
        }
        assert_eq!(a.checksum.algorithm, "sha256");
        assert_eq!(a.checksum.value, "abc123");
    }

    #[test]
    fn adapter_rejects_model_without_pipeline_tag() {
        let mut m = detr_model();
        m.pipeline_tag = None;
        let err = HuggingFaceAdapter::descriptor_from(&m).unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }

    #[test]
    fn adapter_rejects_unknown_pipeline_tag() {
        let mut m = detr_model();
        m.pipeline_tag = Some("not-in-our-table".into());
        let err = HuggingFaceAdapter::descriptor_from(&m).unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }

    #[test]
    fn parse_artifact_format_falls_through_to_other() {
        assert_eq!(parse_artifact_format("onnx"), ArtifactFormat::Onnx);
        assert_eq!(parse_artifact_format("gguf"), ArtifactFormat::Gguf);
        assert_eq!(parse_artifact_format("mlpackage"), ArtifactFormat::MlPackage);
        assert_eq!(
            parse_artifact_format("safetensors"),
            ArtifactFormat::Other("safetensors".into())
        );
    }

    #[test]
    fn parse_precision_falls_through_to_mixed() {
        assert_eq!(parse_precision("fp32"), Precision::Fp32);
        assert_eq!(parse_precision("int4"), Precision::Int4);
        assert_eq!(parse_precision("unknown"), Precision::Mixed);
    }
}
