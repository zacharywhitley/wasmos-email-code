//! Model + capability descriptors — spec §§16-17.
//!
//! Spec §17 is a hard architectural law: a logical model can have
//! many executable artifacts (`.onnx`, `.gguf`, `.tflite`, `.pte`,
//! `.mlpackage`, `.wasm`).  The model is the semantic object; the
//! artifact is one executable representation.  This module
//! captures both, plus the per-capability signature declaration
//! that the resolver (phase 4) will match against.
//!
//! No resolver logic lives here — descriptors are pure data.

use serde::{Deserialize, Serialize};

use crate::operation::{Modality, Operation};

// ── §16 CapabilityDescriptor ─────────────────────────────

/// One input slot on a capability signature.  Multi-input
/// operations (e.g. `GENERATE(Image + Text) -> Text`) declare one
/// [`InputDescriptor`] per slot, in argument order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputDescriptor {
    /// Descriptor-local slot name.  Used by [`crate::invoke::NamedInputs`]
    /// to route positional inputs to the right slot.  Kebab-case
    /// by convention.
    pub name: String,
    /// The modality this slot accepts.
    pub modality: Modality,
    /// Acceptable pixel/audio/text formats for this slot, when the
    /// modality carries a format axis (e.g. `["rgb8"]` for images,
    /// `["utf-8"]` for text).  Empty = format-agnostic.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<String>,
    /// Whether this slot is optional at invoke time.  Multi-input
    /// operations frequently take an optional instruction /
    /// prompt / mask channel.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub optional: bool,
}

/// One output slot on a capability signature.  Every capability
/// declares at least one — the top-level result type is derived
/// from the descriptor's operation + this list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputDescriptor {
    /// Descriptor-local slot name.
    pub name: String,
    /// Output kind wire name — matches the result type variant
    /// (e.g. `"classification"`, `"detection"`, `"embedding"`,
    /// `"estimate:depth-field"`).  Adapters at the boundary lift
    /// this to a concrete result type.
    pub kind: String,
    /// Optional per-slot metadata (e.g. `region: "box2d"` for
    /// `DETECT`, `dimension: 384` for `EMBED`).  Free-form to
    /// leave headroom for domain-specific slots without churning
    /// this struct's shape.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub metadata: serde_json::Map<String, serde_json::Value>,
}

/// Semantic metadata carried alongside a capability signature.
/// This is where descriptor consumers (§20 resolver, §22 pipeline
/// composer) find the free-form annotations that route selection.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SemanticMetadata {
    /// Free-form key/value annotations.  Reserved keys have
    /// well-known meanings:
    ///
    /// - `"labels"` — value is a string identifier for the label
    ///   set (`"coco"`, `"imagenet"`, `"clinical:snomed"`).
    /// - `"task-source"` — value is the external system this
    ///   capability was imported from (`"huggingface"`,
    ///   `"onnx-model-zoo"`).  Purely provenance; not consulted
    ///   for dispatch.
    /// - `"declared"` / `"inferred"` / `"verified"` — boolean-ish
    ///   flags indicating how confidently the capability was
    ///   attached (spec §29 HF integration).
    pub annotations: serde_json::Map<String, serde_json::Value>,
}

/// Parameter schema attached to a capability — spec §16.  Kept as
/// an opaque JSON Schema-shaped payload so descriptor consumers
/// don't need to model every parameter shape in Rust types.  The
/// resolver + adapter layers interpret this per-operation (e.g.
/// `GENERATE`'s temperature/top-p parameters live here).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParameterSchema {
    /// JSON Schema (draft-2020-12) describing the parameter shape.
    /// Empty map = no parameters accepted.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub schema: serde_json::Map<String, serde_json::Value>,
}

/// One capability a model implements — the (operation, inputs,
/// outputs, parameters, semantics) tuple from spec §16.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityDescriptor {
    /// Which of the 11 operations this capability implements.
    pub operation: Operation,
    /// Ordered input slot signatures.
    pub inputs: Vec<InputDescriptor>,
    /// Ordered output slot signatures.
    pub outputs: Vec<OutputDescriptor>,
    /// Parameter schema (optional).
    #[serde(default, skip_serializing_if = "is_empty_param_schema")]
    pub parameters: ParameterSchema,
    /// Semantic metadata + free-form annotations.
    #[serde(default, skip_serializing_if = "is_empty_semantics")]
    pub semantics: SemanticMetadata,
}

fn is_empty_param_schema(p: &ParameterSchema) -> bool {
    p.schema.is_empty()
}

fn is_empty_semantics(s: &SemanticMetadata) -> bool {
    s.annotations.is_empty()
}

// ── §17 ModelArtifact ───────────────────────────────────

/// Executable-artifact format wire tag.  Cognition-canonical wire
/// names for the artifact families the spec's §17 example
/// enumerates, plus an `Other` arm for future formats.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtifactFormat {
    /// ONNX (`.onnx`) — the ORT / TVM / OpenVINO family.
    Onnx,
    /// GGUF (`.gguf`) — llama.cpp family.
    Gguf,
    /// TFLite / LiteRT (`.tflite`).
    Tflite,
    /// ExecuTorch (`.pte`).
    Pte,
    /// Core ML (`.mlpackage`).
    MlPackage,
    /// Wasm component or module (`.wasm`).
    Wasm,
    /// TVM Relax `.tar` archives + `.so` sidecars.
    Tvm,
    /// Any format not in the above list.  Wire name goes in the
    /// carried string.
    Other(String),
}

impl ArtifactFormat {
    /// Canonical wire name.
    pub fn as_str(&self) -> &str {
        match self {
            ArtifactFormat::Onnx => "onnx",
            ArtifactFormat::Gguf => "gguf",
            ArtifactFormat::Tflite => "tflite",
            ArtifactFormat::Pte => "pte",
            ArtifactFormat::MlPackage => "ml-package",
            ArtifactFormat::Wasm => "wasm",
            ArtifactFormat::Tvm => "tvm",
            ArtifactFormat::Other(s) => s.as_str(),
        }
    }
}

impl core::fmt::Display for ArtifactFormat {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Numeric precision the artifact operates at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Precision {
    /// IEEE-754 single (32-bit float).
    Fp32,
    /// IEEE-754 half (16-bit float).
    Fp16,
    /// Brain float 16.
    Bf16,
    /// 8-bit integer.
    Int8,
    /// 4-bit integer.
    Int4,
    /// Mixed precision — declared per-tensor by the artifact.
    Mixed,
}

/// Quantization scheme, when the artifact is quantized.  Wire
/// names track the common family; artifacts using bespoke schemes
/// carry an `Other` string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Quantization {
    /// Post-training quantization to int8.
    Int8Ptq,
    /// Symmetric int8 quantization.
    Int8Symmetric,
    /// 4-bit GGUF Q4_0 family (llama.cpp).
    Q40,
    /// 4-bit GGUF Q4_K_M family.
    Q4Km,
    /// Any other scheme.
    Other(String),
}

/// Hardware / runtime requirements declared by an artifact.
/// Resolver (phase 4) matches these against the calling
/// environment to pick a candidate.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Requirements {
    /// Minimum host memory in bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_memory_bytes: Option<u64>,
    /// Required execution provider families (e.g. `["ort"]`,
    /// `["tvm", "llama-cpp"]`).  Empty = any provider that accepts
    /// the artifact's format.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
    /// Required device families (e.g. `["cpu"]`, `["cpu", "gpu"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Extra free-form requirements (e.g.
    /// `"instruction-set": "avx2"`, `"web-gpu-features":
    /// "shader-f16"`).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Where the artifact bytes live.  Resolvers pull actual bytes via
/// [`crate::descriptor::ModelArtifact::location`] when they compile
/// — the artifact struct itself only names the location.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "scheme", rename_all = "kebab-case")]
pub enum ArtifactLocation {
    /// Local filesystem path.
    File {
        /// Absolute path to the artifact.
        path: String,
    },
    /// Content-addressed store — Xet, OCI, or any other resolver
    /// that keys off a digest.  `uri` names the retrieval scheme;
    /// `digest` is the content hash the resolver validates against
    /// after fetch.
    ContentAddressed {
        /// Retrieval URI (`xet://ns/hash`, `oci://registry/repo@sha256:...`).
        uri: String,
        /// Content digest (hex-encoded, algorithm-prefixed:
        /// `sha256:...`).
        digest: String,
    },
    /// TRI-shaped reference resolved through cognition-resolver.
    Tri {
        /// TRI-shaped identifier.
        tri: String,
    },
}

/// Content digest for artifact integrity — spec §17 `checksum`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Digest {
    /// Digest algorithm (`"sha256"`, `"blake3"`).
    pub algorithm: String,
    /// Hex-encoded digest value.
    pub value: String,
}

/// One executable representation of a model — spec §17.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelArtifact {
    /// Format family.
    pub format: ArtifactFormat,
    /// Where the artifact bytes live.
    pub location: ArtifactLocation,
    /// Numeric precision.
    pub precision: Precision,
    /// Quantization scheme (`None` = not quantized).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantization: Option<Quantization>,
    /// Hardware/runtime requirements.
    #[serde(default, skip_serializing_if = "is_empty_requirements")]
    pub requirements: Requirements,
    /// Content digest for integrity verification.
    pub checksum: Digest,
}

fn is_empty_requirements(r: &Requirements) -> bool {
    r.min_memory_bytes.is_none()
        && r.providers.is_empty()
        && r.devices.is_empty()
        && r.extra.is_empty()
}

// ── §16 ModelDescriptor ──────────────────────────────

/// Free-form model metadata — human-readable name, version tag,
/// tags, license, model card URL, etc.  Purely descriptive; nothing
/// on this struct is consulted for dispatch.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelMetadata {
    /// Display name (e.g. `"DETR ResNet-50"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// SPDX license identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Model-card URL for humans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_card: Option<String>,
    /// Free-form tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Where the model came from — external catalog, upload
/// timestamp, importer version.  Carried alongside for
/// audit/debugging.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Provenance {
    /// External source catalog wire name (`"huggingface"`,
    /// `"onnx-model-zoo"`, `"local"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<String>,
    /// External identifier in that catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    /// ISO-8601 acquisition timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acquired_at: Option<String>,
    /// Importer wire name + version (e.g. `"cognitionc-import-hf/0.4.2"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub importer: Option<String>,
}

/// Normalized model descriptor — spec §16.  The top-level object
/// a model registry hands out.  Callers of the capability API
/// resolve against these; adapters route requests through them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelDescriptor {
    /// Model identifier — typically a `teg:` TRI
    /// (`"teg:model/facebook/detr-resnet-50"`).
    pub id: String,
    /// Immutable revision pin — a digest or version tag.  Two
    /// models with the same `id` but different `revision` are
    /// distinct.
    pub revision: String,
    /// Capabilities this model implements.  A single model can
    /// implement several capabilities (e.g. a joint detection +
    /// classification head).
    pub capabilities: Vec<CapabilityDescriptor>,
    /// Executable artifacts — spec §17 hard architectural law.
    pub artifacts: Vec<ModelArtifact>,
    /// Free-form metadata.
    #[serde(default, skip_serializing_if = "is_empty_metadata")]
    pub metadata: ModelMetadata,
    /// Hardware/runtime requirements at the MODEL level (any
    /// artifact-specific requirements live on
    /// [`ModelArtifact::requirements`]).
    #[serde(default, skip_serializing_if = "is_empty_requirements")]
    pub requirements: Requirements,
    /// Provenance.
    #[serde(default, skip_serializing_if = "is_empty_provenance")]
    pub provenance: Provenance,
}

fn is_empty_metadata(m: &ModelMetadata) -> bool {
    m.display_name.is_none()
        && m.description.is_none()
        && m.license.is_none()
        && m.model_card.is_none()
        && m.tags.is_empty()
}

fn is_empty_provenance(p: &Provenance) -> bool {
    p.catalog.is_none()
        && p.external_id.is_none()
        && p.acquired_at.is_none()
        && p.importer.is_none()
}

impl ModelDescriptor {
    /// `true` if the model declares any capability implementing
    /// the given [`Operation`].
    ///
    /// Cheap linear scan — descriptor capability counts are always
    /// small (typically 1-3).
    pub fn implements(&self, op: Operation) -> bool {
        self.capabilities.iter().any(|c| c.operation == op)
    }

    /// Iterator over capabilities matching the given operation.
    pub fn capabilities_for(&self, op: Operation) -> impl Iterator<Item = &CapabilityDescriptor> {
        self.capabilities.iter().filter(move |c| c.operation == op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_descriptor() -> ModelDescriptor {
        ModelDescriptor {
            id: "teg:model/facebook/detr-resnet-50".into(),
            revision: "sha256:abc123".into(),
            capabilities: vec![CapabilityDescriptor {
                operation: Operation::Detect,
                inputs: vec![InputDescriptor {
                    name: "image".into(),
                    modality: Modality::Image,
                    formats: vec!["rgb8".into()],
                    optional: false,
                }],
                outputs: vec![OutputDescriptor {
                    name: "detections".into(),
                    kind: "detection".into(),
                    metadata: {
                        let mut m = serde_json::Map::new();
                        m.insert("region".into(), serde_json::json!("box2d"));
                        m
                    },
                }],
                parameters: ParameterSchema::default(),
                semantics: SemanticMetadata::default(),
            }],
            artifacts: vec![ModelArtifact {
                format: ArtifactFormat::Onnx,
                location: ArtifactLocation::File { path: "/models/detr.onnx".into() },
                precision: Precision::Fp32,
                quantization: None,
                requirements: Requirements::default(),
                checksum: Digest {
                    algorithm: "sha256".into(),
                    value: "abc123".into(),
                },
            }],
            metadata: ModelMetadata::default(),
            requirements: Requirements::default(),
            provenance: Provenance::default(),
        }
    }

    #[test]
    fn descriptor_implements_reports_true_for_declared_ops() {
        let d = tiny_descriptor();
        assert!(d.implements(Operation::Detect));
        assert!(!d.implements(Operation::Classify));
    }

    #[test]
    fn descriptor_capabilities_for_filters_by_operation() {
        let d = tiny_descriptor();
        assert_eq!(d.capabilities_for(Operation::Detect).count(), 1);
        assert_eq!(d.capabilities_for(Operation::Classify).count(), 0);
    }

    #[test]
    fn descriptor_round_trips_via_json() {
        let d = tiny_descriptor();
        let json = serde_json::to_string(&d).unwrap();
        let back: ModelDescriptor = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);
    }

    #[test]
    fn artifact_format_serialize_uses_wire_name() {
        let f = ArtifactFormat::MlPackage;
        assert_eq!(f.as_str(), "ml-package");
        let json = serde_json::to_string(&f).unwrap();
        assert_eq!(json, "\"ml-package\"");
    }

    #[test]
    fn artifact_format_other_carries_verbatim_string() {
        let f = ArtifactFormat::Other("my-custom-format".into());
        assert_eq!(f.as_str(), "my-custom-format");
    }

    #[test]
    fn artifact_location_content_addressed_serde() {
        let loc = ArtifactLocation::ContentAddressed {
            uri: "xet://models/mnist".into(),
            digest: "sha256:deadbeef".into(),
        };
        let json = serde_json::to_string(&loc).unwrap();
        assert!(json.contains("\"scheme\":\"content-addressed\""));
        let back: ArtifactLocation = serde_json::from_str(&json).unwrap();
        assert_eq!(back, loc);
    }

    #[test]
    fn optional_fields_omit_from_json_when_default() {
        // Build a descriptor whose ModelMetadata / Provenance /
        // ModelDescriptor::requirements / CapabilityDescriptor::
        // parameters / CapabilityDescriptor::semantics /
        // OutputDescriptor::metadata are ALL default — the wire
        // must elide them.
        let mut d = tiny_descriptor();
        // The tiny fixture puts a `region: "box2d"` entry into the
        // output descriptor's metadata; clear it so this test
        // exercises the empty-default elision only.
        for c in &mut d.capabilities {
            for o in &mut c.outputs {
                o.metadata.clear();
            }
        }
        let json = serde_json::to_string(&d).unwrap();
        // The `ModelDescriptor::metadata` (ModelMetadata),
        // `provenance`, top-level `requirements`, and
        // capability-level `parameters` / `semantics` all default
        // to empty and MUST NOT appear.
        //
        // Note: `OutputDescriptor::metadata` is called `metadata`
        // too and can appear — the test above cleared it so
        // asserting the substring is now safe.
        assert!(!json.contains("\"metadata\""));
        assert!(!json.contains("\"provenance\""));
        assert!(!json.contains("\"requirements\""));
        assert!(!json.contains("\"parameters\""));
        assert!(!json.contains("\"semantics\""));
    }
}
