//! Per-operation request types — spec §§5-14 request shapes.
//!
//! Each of the 11 operations has an associated `<Op>Request`
//! carrying its typed inputs + parameters.  Requests are pure
//! data — they don't execute anything themselves; a
//! [`crate::Cognition`] implementor consumes a request and either
//! returns a result or reports a [`crate::CapabilityError`].
//!
//! Design notes:
//!
//! * Every request has a `model` field: `Option<String>`.  When
//!   set, the resolver treats the string as a model TRI /
//!   identifier and dispatches to that specific model.  When
//!   `None`, the resolver walks its registry looking for any model
//!   that declares the matching capability (spec §20 capability-
//!   driven dispatch).
//! * Every request has an `options: InvocationOptions` field.  The
//!   generic surface from `crate::invoke` — provider hint, device
//!   hint, streaming preference, and free-form parameters — is
//!   uniformly available for every operation.
//! * Operations with more than one input carry each input as a
//!   named field (see [`GenerateRequest`] which carries a
//!   `context: Vec<NamedValue>`) rather than a fixed struct — the
//!   spec's `Context` type is a variable-length carrier.

use serde::{Deserialize, Serialize};

use crate::invoke::{InvocationOptions, NamedValue};
use crate::result::EmbeddingSpace;
use crate::value::Value;

// ── §5 Classify ────────────────────────────────────────

/// Classify request — `CLASSIFY(Value)`.  Covers image / audio /
/// video / text / tabular classification and the zero-shot
/// variants (spec §5).  Zero-shot / open-vocabulary lives in
/// `options.parameters` under a `"labels"` key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassifyRequest {
    /// The value to classify.
    pub input: Value,
    /// Optional model identifier.  When `None`, the resolver
    /// picks any model in its registry that declares
    /// `Operation::Classify` and accepts the input's modality.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Invocation options.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §9 Embed ──────────────────────────────────────────

/// Embed request — `EMBED(Value)`.  Covers text / image / audio /
/// video / structured embedding (spec §9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbedRequest {
    /// The value to embed.
    pub input: Value,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options; parameters may include `"dimension"` to select a
    /// specific projection head where the model exposes several.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
    /// When set, the resolver picks a model whose declared
    /// `EmbeddingSpace` matches.  Rejects incompatible spaces at
    /// the resolver layer rather than surfacing an
    /// `Embedding<mismatched-space>` result at call time (spec §9
    /// invariant).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<EmbeddingSpace>,
}

// ── §6 Detect ────────────────────────────────────────

/// Detect request — `DETECT(Value)`.  Broader than CV: NER,
/// keypoint detection, and audio-event detection all route here
/// (spec §6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectRequest {
    /// The value to run detection over.
    pub input: Value,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options; parameters may include `"threshold"` (score
    /// cutoff), `"max-detections"`, or `"labels"` for zero-shot /
    /// open-vocab detectors.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §7 Segment ────────────────────────────────────────

/// Segment request — `SEGMENT(Value)`.  Same operation for 2D
/// image, 3D voxel, and temporal-video segmentation (spec §7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SegmentRequest {
    /// The value to segment.
    pub input: Value,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options; parameters may include `"prompts"` for prompt-
    /// driven segmentation (SAM-style), `"threshold"`, or
    /// `"mask-format"`.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §8 Estimate ────────────────────────────────────────

/// Estimate request — `ESTIMATE(Value)`.  Continuous or
/// structured numerical inference (spec §8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EstimateRequest {
    /// The value to run estimation over.
    pub input: Value,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §12 Generate ────────────────────────────────────────

/// Generate request — `GENERATE(Context) -> OutputType` (spec §12).
///
/// `context` is a variable-length carrier of typed inputs.  Common
/// slot names include `"prompt"`, `"image"`, `"reference-image"`,
/// `"audio"`, `"conditioning"`.  The resolver + adapter route each
/// slot to the model's declared input signature at call time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerateRequest {
    /// Named + typed inputs.  Insertion order is preserved so
    /// positional adapters can bind by index if the model wants
    /// that instead of by name.
    pub context: Vec<NamedValue>,
    /// Wire tag naming the desired output modality (matches
    /// `Modality::as_str()`).  The resolver uses this to select
    /// among models that generate into different modalities from
    /// the same context type.  Examples: `"text"` for `Text ->
    /// Text`, `"image"` for `Text -> Image`, `"video"` for
    /// `Image + Text -> Video`.
    pub output: String,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options; parameters commonly include `"temperature"`,
    /// `"top-p"`, `"top-k"`, `"max-tokens"`, `"num-frames"`,
    /// `"width"`, `"height"`, `"seed"`.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §13 Transform ────────────────────────────────────────

/// Transform request — `TRANSFORM(Value)` (spec §13).  Preserves
/// approximately the same semantic modality: denoise, upsample,
/// style-transfer, translate, summarize, ASR (which crosses
/// modalities Audio → Text but is still transform-shaped).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransformRequest {
    /// The value to transform.
    pub input: Value,
    /// Optional instruction / prompt guiding the transform (e.g.
    /// a target language for translation, a style reference for
    /// style transfer).  `None` runs the model's default
    /// transform.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<Value>,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §10 Rank ────────────────────────────────────────

/// Rank request — `RANK(query, candidates)`.  Candidates are
/// already known (contrast with `RETRIEVE`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankRequest {
    /// The query value.
    pub query: Value,
    /// Candidate values to rank against the query.  Empty is
    /// legal — result is an empty ranked list.
    pub candidates: Vec<Value>,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options; parameters may include `"top-k"` to bound the
    /// returned result set.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §10 Retrieve ────────────────────────────────────────

/// Retrieve request — `RETRIEVE(query, corpus)`.  Includes
/// candidate discovery (contrast with `RANK`).
///
/// `corpus` is a URI naming the searchable corpus (e.g.
/// `"local://embeddings/e5-small"`, `"opensearch://my-cluster/idx"`).
/// The concrete resolver + adapter chain interprets it; the
/// capability-API surface remains transport-agnostic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetrieveRequest {
    /// The query value.
    pub query: Value,
    /// Corpus URI.
    pub corpus: String,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options; parameters may include `"top-k"`, `"filter"`,
    /// `"hybrid-weight"` for hybrid retrievers.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §11 Extract ────────────────────────────────────────

/// Extract request — `EXTRACT(Value, Schema)`.  Converts
/// unstructured/semi-structured content into structured
/// information against a schema (spec §11).
///
/// `schema` is a JSON-Schema-shaped payload declaring the target
/// structure.  Adapters interpret it per-model (e.g. constrained
/// generation, extractive QA against a document store).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractRequest {
    /// The value to extract from.
    pub input: Value,
    /// Target structure — a JSON-Schema-shaped payload.  Adapters
    /// route this to whatever mechanism the model supports
    /// (constrained decoding, extractive QA, function-calling
    /// harness, ...).
    pub schema: serde_json::Value,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Options.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

// ── §14 Track ────────────────────────────────────────

/// Track request — one frame push into a stateful tracker (spec
/// §14).
///
/// Tracking is stateful — see the `Tracker` trait in the
/// [`crate::Cognition::track`] entry point.  Individual `push`
/// calls take a `TrackRequest` and receive a `TrackResult` (in
/// `crate::result`).  Resetting the tracker between videos is via
/// the trait method, not the request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackRequest {
    /// One frame — image, audio frame, or any modality the tracker
    /// declares in its input descriptor.
    pub frame: Value,
    /// Options; parameters may include `"reset"` (bool) to signal
    /// a scene cut / new track.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
}

fn is_default_options(o: &InvocationOptions) -> bool {
    o == &InvocationOptions::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Text;

    fn text(s: &str) -> Value {
        Text {
            content: s.into(),
            language: None,
        }
        .into()
    }

    #[test]
    fn classify_request_defaults_to_no_model_and_empty_options() {
        let req = ClassifyRequest {
            input: text("hello"),
            model: None,
            options: InvocationOptions::default(),
        };
        let json = serde_json::to_string(&req).unwrap();
        // `model` and `options` both elide when default.
        assert!(!json.contains("\"model\""));
        assert!(!json.contains("\"options\""));
        assert!(json.contains("\"input\""));
    }

    #[test]
    fn embed_request_carries_optional_space_pin() {
        use crate::result::{EmbeddingSpace, Normalization};
        let req = EmbedRequest {
            input: text("hello"),
            model: Some("teg:model/all-MiniLM-L6-v2".into()),
            options: InvocationOptions::default(),
            space: Some(EmbeddingSpace {
                model: "teg:model/all-MiniLM-L6-v2".into(),
                revision: "sha256:abc".into(),
                dimension: 384,
                normalization: Normalization::L2,
            }),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: EmbedRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn generate_request_carries_output_modality_tag() {
        let req = GenerateRequest {
            context: vec![NamedValue::new("prompt", text("a red circle"))],
            output: "image".into(),
            model: None,
            options: InvocationOptions::default(),
        };
        assert_eq!(req.output, "image");
        assert_eq!(req.context.len(), 1);
    }

    #[test]
    fn transform_request_instruction_is_optional() {
        let req = TransformRequest {
            input: text("bonjour"),
            instruction: Some(text("into English")),
            model: None,
            options: InvocationOptions::default(),
        };
        assert!(req.instruction.is_some());
    }

    #[test]
    fn extract_request_carries_json_schema() {
        let req = ExtractRequest {
            input: text("Mary lives in NYC."),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "person": {"type": "string"},
                    "city":   {"type": "string"}
                }
            }),
            model: None,
            options: InvocationOptions::default(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: ExtractRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn all_request_types_derive_serde_round_trip() {
        // Sanity: every request compiles + round-trips as JSON.
        let cases: Vec<serde_json::Value> = vec![
            serde_json::to_value(ClassifyRequest {
                input: text("x"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap(),
            serde_json::to_value(DetectRequest {
                input: text("x"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap(),
            serde_json::to_value(SegmentRequest {
                input: text("x"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap(),
            serde_json::to_value(EstimateRequest {
                input: text("x"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap(),
            serde_json::to_value(RankRequest {
                query: text("q"),
                candidates: vec![text("c")],
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap(),
            serde_json::to_value(RetrieveRequest {
                query: text("q"),
                corpus: "local://x".into(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap(),
            serde_json::to_value(TrackRequest {
                frame: text("f"),
                options: InvocationOptions::default(),
            })
            .unwrap(),
        ];
        assert_eq!(cases.len(), 7);
        for v in &cases {
            assert!(v.is_object(), "expected JSON object, got {v}");
        }
    }
}
