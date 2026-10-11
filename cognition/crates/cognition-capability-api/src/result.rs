//! Semantic result types the capability API returns — spec §§5-9.
//!
//! Kept deliberately small: five result types
//! ([`Classification`], [`Detection`], [`Segmentation`],
//! [`Estimate`], [`Embedding`]) shared across every modality
//! variant of an operation.  The zero-shot / open-vocabulary
//! distinction lives in *request configuration*, not the result
//! type — spec §5.
//!
//! Load-bearing invariant: [`EmbeddingSpace`] identity, spec §9.
//! Two vectors with the same dimension are NOT necessarily
//! comparable; higher layers MUST prevent accidental comparison
//! across incompatible spaces unless the caller explicitly
//! overrides.

use serde::{Deserialize, Serialize};

use crate::value::Tensor;

// ── §5 Classification ────────────────────────────────────────

/// A single class prediction — label + confidence.  Order in
/// [`Classification::predictions`] is by descending score
/// (highest-confidence prediction first) unless the descriptor
/// declares otherwise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassPrediction {
    /// Human-readable label, e.g. `"tabby cat"`, `"positive"`,
    /// `"pulmonary-nodule"`.
    pub label: String,
    /// Confidence score in `[0.0, 1.0]` — softmax probability for
    /// single-label classifiers, sigmoid for multi-label, or
    /// caller-supplied when the underlying model returns other
    /// score shapes.
    pub score: f32,
}

/// Result of `CLASSIFY(*)`.  Covers image/audio/video/text/tabular
/// classification and the zero-shot variants (spec §5).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Classification {
    /// Predictions, typically ranked by descending score.  Empty
    /// list is legal — indicates the model rejected the input.
    pub predictions: Vec<ClassPrediction>,
}

// ── §6 Detection ────────────────────────────────────────────

/// Axis-aligned 2D bounding box in *source-image coordinates*.
/// Origin is top-left; positive Y goes down.  Fields are `f32`
/// pixel-space values, not normalized — matches every real-world
/// detector's output.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Box2D {
    /// Left edge, source-image X.
    pub x: f32,
    /// Top edge, source-image Y.
    pub y: f32,
    /// Box width in pixels.
    pub width: f32,
    /// Box height in pixels.
    pub height: f32,
}

/// Axis-aligned 3D bounding box — CT/MR volume coordinates or
/// world-space (adapters declare which via descriptor metadata).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Box3D {
    /// Min corner X.
    pub x: f32,
    /// Min corner Y.
    pub y: f32,
    /// Min corner Z.
    pub z: f32,
    /// Extent along X.
    pub width: f32,
    /// Extent along Y.
    pub height: f32,
    /// Extent along Z.
    pub depth: f32,
}

/// A single 2D keypoint — x/y + optional visibility.  Order within
/// a `Vec<Keypoint>` is model-defined (e.g. COCO 17-keypoint order
/// for pose estimators).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Keypoint {
    /// Source-image X.
    pub x: f32,
    /// Source-image Y.
    pub y: f32,
    /// Optional visibility flag (0 = not labeled, 1 = labeled but
    /// occluded, 2 = labeled and visible — COCO convention).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<u8>,
}

/// Half-open time range in seconds — used by audio-event detection
/// and video temporal detection.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TimeRange {
    /// Start time, seconds from the input's zero.
    pub start_seconds: f32,
    /// End time (exclusive).
    pub end_seconds: f32,
}

/// Byte-offset span within a text input — used by NER + token
/// classification.  `start` inclusive, `end` exclusive; both are
/// UTF-8 byte offsets, not char indices, so callers can slice the
/// original bytes without reinterpreting.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TextSpan {
    /// Start byte offset (inclusive).
    pub start: u32,
    /// End byte offset (exclusive).
    pub end: u32,
}

/// Region carrier — [`DetectedObject::region`] holds one of these
/// (spec §6).  The `Region` enum lets NER, keypoint detection, and
/// audio-event detection all route through the same top-level
/// [`Detection`] type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Region {
    /// Axis-aligned 2D bounding box.
    Box2D(Box2D),
    /// Axis-aligned 3D bounding box.
    Box3D(Box3D),
    /// Polygon vertices in source-image coordinates.
    Polygon(Vec<(f32, f32)>),
    /// Model-defined keypoint set (pose, hand landmarks).
    Keypoints(Vec<Keypoint>),
    /// Half-open time range (audio events, video temporal
    /// segments).
    TimeRange(TimeRange),
    /// UTF-8 byte-offset span (NER, token classification).
    Span(TextSpan),
}

/// A single detected instance — label + score + region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedObject {
    /// Class label.
    pub label: String,
    /// Confidence score in `[0.0, 1.0]`.
    pub score: f32,
    /// The detected region (2D box, 3D box, polygon, keypoints,
    /// time range, or text span).
    pub region: Region,
    /// Stable identifier across frames for temporally-tracked
    /// objects (§14 track).  Set by trackers (ByteTrack / SORT /
    /// DeepSORT-style substrates) so downstream consumers can
    /// identify the same physical object across frames; single-
    /// shot detectors leave this `None`.
    ///
    /// Format is caller-defined — trackers typically emit a
    /// stable stringified integer (`"1"`, `"2"`, ...); consumers
    /// treat the value opaquely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Panoptic-segmentation "thing" vs. "stuff" distinction —
    /// `Some(true)` for a countable instance (person, car, dog),
    /// `Some(false)` for a stuff region (sky, road, grass),
    /// `None` when the backend doesn't publish the distinction
    /// (every plain object detector today falls here).  Mirrors
    /// [`Segment::is_thing`] so panoptic backends that emit both
    /// [`DetectedObject`] boxes and [`Segment`] masks can tag
    /// each object identically.  Additive extension; callers that
    /// ignore the field see no behavior change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_thing: Option<bool>,
}

/// Result of `DETECT(*)`.  Broader than computer vision — spec §6:
/// NER, keypoint detection, and audio-event detection all route
/// here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Detection {
    /// The detected instances, order model-defined.
    pub objects: Vec<DetectedObject>,
}

// ── §7 Segmentation ────────────────────────────────────────

/// Mask representation — spec §7 requires bitmap / RLE / polygon /
/// sparse / tensor.  Each arm carries the raw payload; adapters
/// convert between representations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Mask {
    /// Dense boolean bitmap — one byte per pixel/voxel, non-zero =
    /// mask member.  Shape lives in the enclosing segment's parent
    /// descriptor; adapters ensure it matches the source value.
    Bitmap {
        /// Raw bitmap bytes (row-major for 2D, z-slice for 3D).
        data: crate::value::Buffer,
        /// Mask dimensions in the order matching the source
        /// value's axes.
        shape: Vec<u32>,
    },
    /// Run-length-encoded mask.  Encoding scheme is model-defined
    /// (COCO RLE is the common default); descriptor metadata
    /// declares the specific variant.
    Rle {
        /// Encoded run-length payload.
        data: crate::value::Buffer,
        /// Encoding wire name (e.g. `"coco-rle"`, `"cocoapi"`,
        /// `"png-8bit"`).
        encoding: String,
        /// Mask dimensions.
        shape: Vec<u32>,
    },
    /// Vector polygon(s) — outer ring first, subsequent rings are
    /// holes.  Coordinates in source-value space.
    Polygon(Vec<Vec<(f32, f32)>>),
    /// Sparse set of pixel/voxel indices.  Useful for very small
    /// masks or per-instance overlays.  Indices are into a
    /// row-major flat coordinate space.
    Sparse {
        /// Flat indices of mask members.
        indices: Vec<u64>,
        /// Mask dimensions.
        shape: Vec<u32>,
    },
    /// Raw tensor — floating-point score maps or multi-class label
    /// maps where a bitmap doesn't fit.
    Tensor(Tensor),
}

/// A single labeled segment — label + optional score + mask.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    /// Class label, when the segmenter is semantic.  `None` for
    /// instance-only segmenters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Confidence score, when the segmenter emits one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
    /// Panoptic-segmentation "thing" vs. "stuff" distinction —
    /// `Some(true)` for a countable instance (person, car, dog),
    /// `Some(false)` for a stuff region (sky, road, grass),
    /// `None` when the backend doesn't publish the distinction
    /// (every semantic-seg + prompt-driven backend today falls
    /// here).  Additive extension; callers that ignore the field
    /// see no behavior change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_thing: Option<bool>,
    /// The mask payload.
    pub mask: Mask,
}

/// Result of `SEGMENT(*)`.  Same top-level type serves 2D image
/// segmentation, 3D voxel segmentation, and temporal video
/// segmentation — mask shape distinguishes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Segmentation {
    /// The segments.
    pub segments: Vec<Segment>,
}

// ── §8 Estimation ────────────────────────────────────────

/// Confidence carrier for [`Estimate`] — either a scalar (single
/// score) or a full distribution/interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Confidence {
    /// Single scalar confidence in `[0.0, 1.0]`.
    Scalar(f32),
    /// Interval-style confidence — `[low, high]` bounds around the
    /// point estimate at a caller-declared confidence level.
    Interval {
        /// Lower bound.
        low: f32,
        /// Upper bound.
        high: f32,
        /// Confidence level the interval represents (e.g. 0.95).
        level: f32,
    },
    /// Full distribution as a tensor — the shape matches the
    /// underlying estimate's shape (spec §8 note on `EstimateValue`
    /// variants).
    Distribution(Tensor),
}

/// The estimate's payload — spec §8 enumerates four shapes.
///
/// Uses adjacently-tagged serde representation
/// (`{"kind":"scalar","value":3.14}`) rather than
/// internally-tagged because serde forbids internally-tagged
/// newtype variants containing primitives (`Scalar(f64)`).  The
/// adjacent form also keeps the wire uniform: every payload lives
/// under `value`, discriminant under `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum EstimateValue {
    /// Single scalar value — age estimation, risk prediction.
    Scalar(f64),
    /// Fixed-length vector — tabular regression with several
    /// outputs.
    Vector(Tensor),
    /// Field-shaped estimate — depth map, optical flow, normal
    /// map.  Shape matches the input value's spatial extent.
    Field(Tensor),
    /// Structured estimate (e.g. pose parameters, calibration).
    Structured(crate::value::StructuredValue),
}

/// Result of `ESTIMATE(*)`.  Continuous or structured numerical
/// inference — spec §8.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    /// The estimate's payload.
    pub value: EstimateValue,
    /// Optional confidence carrier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<Confidence>,
}

// ── §9 Embedding ─────────────────────────────────────────

/// Normalization applied to the embedding vector.  Adapters
/// declare this in their descriptor + attach it to every emitted
/// vector so comparison semantics stay explicit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Normalization {
    /// No normalization — raw model output.
    None,
    /// L2-normalized to unit length — `||v||_2 == 1`.  Enables
    /// cosine similarity as a dot product.
    L2,
    /// L1-normalized — `sum(|v_i|) == 1`.
    L1,
    /// Layer-normalized — mean 0, variance 1 across the vector.
    Layer,
}

/// Identity of the vector space an [`Embedding`] lives in.  Spec
/// §9 requires that two 768-d vectors are NOT necessarily
/// comparable — higher-level surfaces MUST prevent accidental
/// comparison across incompatible spaces unless the caller
/// explicitly overrides.
///
/// The `model` + `revision` fields together uniquely identify the
/// producer.  `dimension` + `normalization` catch mismatches at
/// the type-check layer before any dot-product runs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EmbeddingSpace {
    /// Model identifier, typically a `teg:` TRI (e.g.
    /// `"teg:model/sentence-transformers/all-MiniLM-L6-v2"`).
    /// Adapters produce this from their descriptor's `id` field.
    pub model: String,
    /// Immutable revision pin — a digest or version tag.  Two
    /// spaces with the same `model` but different `revision` are
    /// distinct.
    pub revision: String,
    /// Vector dimension.  Catches shape mismatches before a dot
    /// product panics.
    pub dimension: u32,
    /// Normalization applied to every vector in this space.
    pub normalization: Normalization,
}

impl EmbeddingSpace {
    /// `true` when two spaces are compatible for comparison —
    /// same model + same revision + same dimension + same
    /// normalization.  Higher layers should call this before any
    /// cross-space dot product.
    pub fn is_compatible(&self, other: &EmbeddingSpace) -> bool {
        self == other
    }
}

/// Result of `EMBED(*)`.  Vector + the space it lives in — spec §9.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Embedding {
    /// The vector.  `Tensor::shape` must be a rank-1 tensor with
    /// element count matching `space.dimension`.
    pub vector: Tensor,
    /// The vector space's identity.
    pub space: EmbeddingSpace,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Buffer;

    #[test]
    fn classification_default_is_empty() {
        let c = Classification::default();
        assert!(c.predictions.is_empty());
    }

    #[test]
    fn detection_default_is_empty() {
        let d = Detection::default();
        assert!(d.objects.is_empty());
    }

    #[test]
    fn region_serde_tags_via_kebab_case_kind() {
        let r = Region::Box2D(Box2D {
            x: 1.0,
            y: 2.0,
            width: 10.0,
            height: 20.0,
        });
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"kind\":\"box2-d\""));
        let back: Region = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn span_uses_utf8_byte_offsets_by_convention() {
        // Documented in the doc-comment: `start`/`end` are UTF-8
        // byte offsets, not char indices.  Test pins the semantic
        // by carrying a byte range that spans a multi-byte char.
        let text = "café — the é occupies 2 bytes";
        let span = TextSpan { start: 3, end: 5 };
        // Bytes 3..5 in that string cover the trailing 'é' (0xC3
        // 0xA9 in UTF-8).  The type itself doesn't enforce this
        // (that's on the caller); this test is documentation.
        let slice = &text.as_bytes()[span.start as usize..span.end as usize];
        assert_eq!(slice, &[0xC3, 0xA9]);
    }

    #[test]
    fn embedding_space_incompatibility_catches_different_dims() {
        let a = EmbeddingSpace {
            model: "teg:model/a".into(),
            revision: "sha256:a".into(),
            dimension: 384,
            normalization: Normalization::L2,
        };
        let b = EmbeddingSpace { dimension: 768, ..a.clone() };
        assert!(!a.is_compatible(&b));
    }

    #[test]
    fn embedding_space_incompatibility_catches_different_revisions() {
        let a = EmbeddingSpace {
            model: "teg:model/all-MiniLM-L6-v2".into(),
            revision: "sha256:a".into(),
            dimension: 384,
            normalization: Normalization::L2,
        };
        let b = EmbeddingSpace {
            revision: "sha256:b".into(),
            ..a.clone()
        };
        // Same model, same dimension, same normalization, but
        // DIFFERENT revision — must be incompatible per spec §9.
        assert!(!a.is_compatible(&b));
    }

    #[test]
    fn embedding_space_compatible_when_all_four_match() {
        let a = EmbeddingSpace {
            model: "teg:model/x".into(),
            revision: "sha256:1".into(),
            dimension: 384,
            normalization: Normalization::L2,
        };
        let b = a.clone();
        assert!(a.is_compatible(&b));
    }

    #[test]
    fn estimate_value_serde_tags_via_kind() {
        let v = EstimateValue::Scalar(3.14);
        let json = serde_json::to_string(&v).unwrap();
        assert!(json.contains("\"kind\":\"scalar\""));
    }

    #[test]
    fn mask_bitmap_carries_shape() {
        let m = Mask::Bitmap {
            data: Buffer::from_vec(vec![0, 1, 1, 0]),
            shape: vec![2, 2],
        };
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains("\"kind\":\"bitmap\""));
        let back: Mask = serde_json::from_str(&json).unwrap();
        assert_eq!(back, m);
    }
}
