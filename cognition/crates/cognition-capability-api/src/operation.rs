//! The 11-op capability vocabulary + the 10-modality media
//! vocabulary from spec §3.
//!
//! Both are deliberately hard to expand.  §32 of the spec is the
//! design rule: an [`Operation`] is a fundamental semantic
//! transformation, not a model family, architecture, framework,
//! runtime, provider, or externally defined task name.  Hugging
//! Face invents new tasks every year; that in itself is not a
//! justification for a new operation here.
//!
//! `Modality` may grow more freely — domain-specific modalities
//! (e.g. `DICOM_IMAGE`, `FHIR_RESOURCE`, `ECG`, `WAVEFORM`) can
//! register without changing the core API, per spec §3.2 note.
//! The [`Modality::Extension`] arm carries an interned string for
//! those cases so a new modality lands as data, not as an enum
//! variant.

use serde::{Deserialize, Serialize};

/// The 11 fundamental Cognition capability operations, from spec
/// §3.1.  Each represents a class of semantic transformation.
///
/// Ordering matches the spec's enumeration; discriminant values are
/// stable so serialized descriptors round-trip byte-identically
/// across compiler versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Operation {
    /// Assign one or more labels + confidence scores to a value.
    /// Covers image / audio / video / text / tabular / zero-shot
    /// classification variants — the zero-shot / open-vocabulary
    /// distinction belongs in request configuration, not the
    /// result type.
    Classify,

    /// Project a value into a vector space.  Result carries
    /// [`crate::result::EmbeddingSpace`] identity; two vectors are
    /// NOT necessarily comparable across spaces (spec §9).
    Embed,

    /// Locate one or more regions of interest within a value.
    /// Broader than computer-vision — NER (`Text ->
    /// Detection<TextSpan>`), keypoint detection, audio-event
    /// detection all route here.
    Detect,

    /// Partition a value into labeled sub-regions with masks.
    /// 2D / 3D-voxel / temporal masks share this operation
    /// (spec §7).
    Segment,

    /// Continuous or structured numerical inference — depth,
    /// optical flow, pose, tabular regression, quality
    /// estimation, risk prediction (spec §8).
    Estimate,

    /// Create a new artifact from a conditioning context.
    /// Strongly multimodal — the entire HF cross-modal Cartesian
    /// product collapses to this one operation (spec §12).
    Generate,

    /// Transform a value while retaining approximately the same
    /// semantic modality — denoising, super-resolution, style
    /// transfer, translation, summarization, ASR (spec §13).
    Transform,

    /// Order a set of candidates by relevance to a query.
    /// Candidates are already known (contrast with `Retrieve`).
    Rank,

    /// Find candidates from a corpus relevant to a query.
    /// Includes candidate discovery (contrast with `Rank`).
    Retrieve,

    /// Convert unstructured or semi-structured content into
    /// structured information against a schema (NER, document
    /// field extraction, question answering, table extraction).
    /// QA is a specialized extraction (spec §11):
    /// `EXTRACT(document, schema = Answer(question))`.
    Extract,

    /// Follow entities across time with persistent state.  Not
    /// intrinsically visual — objects, speakers, entities,
    /// signals, events (spec §14).
    Track,
}

impl Operation {
    /// All 11 operations in declaration order — useful for
    /// enumeration + registry seeding.
    pub const ALL: &'static [Operation] = &[
        Operation::Classify,
        Operation::Embed,
        Operation::Detect,
        Operation::Segment,
        Operation::Estimate,
        Operation::Generate,
        Operation::Transform,
        Operation::Rank,
        Operation::Retrieve,
        Operation::Extract,
        Operation::Track,
    ];

    /// Canonical wire name — the kebab-case string used in
    /// descriptor YAML / JSON and in capability TRIs (matches
    /// `#[serde(rename_all = "kebab-case")]` above).
    pub const fn as_str(self) -> &'static str {
        match self {
            Operation::Classify => "classify",
            Operation::Embed => "embed",
            Operation::Detect => "detect",
            Operation::Segment => "segment",
            Operation::Estimate => "estimate",
            Operation::Generate => "generate",
            Operation::Transform => "transform",
            Operation::Rank => "rank",
            Operation::Retrieve => "retrieve",
            Operation::Extract => "extract",
            Operation::Track => "track",
        }
    }
}

impl core::fmt::Display for Operation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The 10-modality media vocabulary from spec §3.2, plus an
/// `Extension` arm for domain-specific registrations.
///
/// The extension arm accepts an interned identifier (e.g.
/// `"dicom-image"`, `"fhir-resource"`, `"ecg"`, `"waveform"`) so a
/// new modality lands as data.  Extension modalities MUST use
/// kebab-case wire names to line up with descriptor serialization.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Modality {
    /// Human-language text (UTF-8).
    Text,
    /// Raster image — one or more channels of pixel data.
    Image,
    /// Sequence of frames + optional audio track.
    Video,
    /// Time-domain audio (any sample rate / channel count).
    Audio,
    /// Structured document (PDF, DOCX, HTML) — carries layout +
    /// text + optionally images.
    Document,
    /// Tabular data — rows of typed cells.
    Table,
    /// Raw tensor with dtype + shape.  Escape hatch for models
    /// whose semantic input isn't naturally one of the other
    /// modalities.
    Tensor,
    /// 3D volumetric data (medical CT/MR, occupancy grids).
    Volume,
    /// Unordered set of 3D points, optionally with per-point
    /// attributes.
    PointCloud,
    /// Structured data with a schema — records, graphs, JSON-shaped
    /// values.  Contrast with `Tensor` (numerical) and `Table`
    /// (rectangular).
    Structured,
    /// Domain-specific modality registered at deploy time.  The
    /// interned string is the modality's kebab-case wire name.
    Extension(String),
}

impl Modality {
    /// The 10 core modalities from spec §3.2, without any
    /// registered extensions.  Domain-specific modalities are
    /// runtime-registered and don't appear here.
    pub const CORE: &'static [Modality] = &[
        Modality::Text,
        Modality::Image,
        Modality::Video,
        Modality::Audio,
        Modality::Document,
        Modality::Table,
        Modality::Tensor,
        Modality::Volume,
        Modality::PointCloud,
        Modality::Structured,
    ];

    /// Kebab-case wire name for descriptor serialization.  For
    /// `Extension(name)` returns the interned name verbatim.
    pub fn as_str(&self) -> &str {
        match self {
            Modality::Text => "text",
            Modality::Image => "image",
            Modality::Video => "video",
            Modality::Audio => "audio",
            Modality::Document => "document",
            Modality::Table => "table",
            Modality::Tensor => "tensor",
            Modality::Volume => "volume",
            Modality::PointCloud => "point-cloud",
            Modality::Structured => "structured",
            Modality::Extension(name) => name.as_str(),
        }
    }

    /// `true` when this modality is one of the 10 core arms;
    /// `false` for `Extension(_)`.
    pub const fn is_core(&self) -> bool {
        !matches!(self, Modality::Extension(_))
    }
}

impl core::fmt::Display for Modality {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_all_returns_eleven_in_declaration_order() {
        assert_eq!(Operation::ALL.len(), 11);
        assert_eq!(Operation::ALL[0], Operation::Classify);
        assert_eq!(Operation::ALL[10], Operation::Track);
    }

    #[test]
    fn operation_as_str_is_kebab_case() {
        for op in Operation::ALL {
            let s = op.as_str();
            assert!(!s.contains('_'), "operation `{}` should be kebab-case", s);
            assert_eq!(s, s.to_lowercase());
        }
    }

    #[test]
    fn operation_serde_round_trips_via_kebab_case_name() {
        for op in Operation::ALL {
            let json = serde_json::to_string(op).unwrap();
            assert_eq!(json, format!("\"{}\"", op.as_str()));
            let back: Operation = serde_json::from_str(&json).unwrap();
            assert_eq!(back, *op);
        }
    }

    #[test]
    fn modality_core_has_ten_arms() {
        assert_eq!(Modality::CORE.len(), 10);
        for m in Modality::CORE {
            assert!(m.is_core());
        }
    }

    #[test]
    fn modality_extension_carries_wire_name_verbatim() {
        let m = Modality::Extension("dicom-image".into());
        assert_eq!(m.as_str(), "dicom-image");
        assert!(!m.is_core());
        // Round-trip via serde as an untagged tag/content form —
        // Extension is a data-shaped arm so serde emits it as
        // `{"extension":"dicom-image"}` under the default
        // representation.
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains("dicom-image"));
        let back: Modality = serde_json::from_str(&json).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn modality_wire_names_are_kebab_case() {
        for m in Modality::CORE {
            let s = m.as_str();
            assert!(!s.contains('_'), "modality `{}` should be kebab-case", s);
            assert_eq!(s, s.to_lowercase());
        }
    }

    #[test]
    fn display_matches_as_str() {
        assert_eq!(format!("{}", Operation::Classify), "classify");
        assert_eq!(format!("{}", Modality::PointCloud), "point-cloud");
        assert_eq!(
            format!("{}", Modality::Extension("ecg".into())),
            "ecg"
        );
    }
}
