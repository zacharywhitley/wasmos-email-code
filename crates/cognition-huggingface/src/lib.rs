//! Cognition HuggingFace importer — crate skeleton.
//!
//! Reads a HuggingFace model card + artifact bundle and
//! emits a Cognition manifest + component-composed pipeline
//! satisfying one of the framework's semantic capabilities.
//! See `docs/spec/cognition-huggingface-importer.md` for
//! the design.
//!
//! # Status
//!
//! Phase 0.  Crate stub — no runtime code yet.
//! Implementation lands as follow-up sessions per the
//! `docs/spec/cognition-semantic-model-framework.md` §0
//! priority queue items #4 + #6.
//!
//! # Vertical slice: Whisper
//!
//! The first vertical slice imports OpenAI Whisper from
//! HuggingFace (`openai/whisper-tiny.en` or similar).
//! Whisper is the framework's `transcribe` capability;
//! this slice validates the whole importer surface end-to-
//! end against a real HF card + tokenizer + weights.

pub mod card;
pub mod plan;
pub mod preflight;
pub mod xet_fetch;

pub use card::{
    CardError, HuggingfaceCard, HuggingfaceConfig, HuggingfacePreprocessor,
    HuggingfaceTokenizer,
};
pub use plan::{
    runtime_component_is_aspirational, ArtifactSpec, HuggingfaceSource, ImportPlan,
    PlanError, PreprocessorSpec, Quantization, Runtime, TokenizerSpec,
};

/// Placeholder version constant — swapped for a real crate
/// version when the first implementation slice lands.
///
/// Bumped in lockstep with `docs/spec/cognition-huggingface-
/// importer.md`'s section §version-bump-log.
pub const VERSION: &str = "0.1.0-phase1";

/// The framework's semantic capability namespace this
/// importer can target.  A HF model card's `task` field
/// maps 1:1 to one of these.  Expanding this list is
/// additive — new tasks land as their own slice per queue
/// items #4-#10.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub enum SemanticCapability {
    Transcribe,
    Embed,
    Classify,
    /// Image object-detection.  Semantic verb for RT-DETR /
    /// DETR / YOLOS / OWL-ViT / OWL-v2 / palm-detect-family
    /// cards.  Routes to `detect-component` (`tegmentum:ai/vision`
    /// today; `cognition:detect@1.0.0` per the newer spec).
    Detect,
    /// Text-side named-entity recognition + zero-shot NER.
    /// Semantic verb for GLiNER-family cards +
    /// `ForTokenClassification` architectures.  Routes to
    /// `gliner-component` (`tegmentum:ai/ner`).
    ///
    /// Split from `Detect` after Phase 1 dogfood: routing table
    /// used to send `ForTokenClassification` cards to
    /// `detect-component`, which is image-object-detect only.
    /// See [[cognition-hf-importer-darc-live]].
    Ner,
    Generate,
    Recognize,
    /// Image / video segmentation.  Semantic verb for SAM /
    /// SAM-2 / Mask2Former / DeepLabV3+ / SegFormer families.
    /// Routes to `segment-component` (`tegmentum:ai/segment`,
    /// see `wit/segment.wit`).  HF pipeline tags:
    /// `image-segmentation` and `mask-generation`.
    Segment,
    /// Numerical estimate — depth field / optical flow / scalar
    /// regression.  Semantic verb for Depth-Anything / DPT /
    /// MiDaS (depth), RAFT / GMFlow / PWC-Net (flow), and
    /// regression-head cards generally.  Routes to
    /// `depth-estimate-component` / `flow-estimate-component`
    /// / `regression-estimate-component` per repo-hint
    /// discrimination (`tegmentum:ai/depth`, `.../flow`,
    /// `.../scalar-regression`; see `wit/estimate.wit`).  HF
    /// pipeline tag: `depth-estimation`.
    Estimate,
    /// Multi-object tracking with stable IDs across a video
    /// stream.  Semantic verb for ByteTrack / SORT / DeepSORT
    /// / SAM-2 video-mode.  Routes to `track-bytetrack-component`
    /// (`tegmentum:ai/track-session`; see `wit/track-session.wit`).
    /// No canonical HF pipeline tag — recognised by card
    /// architectures + repo-name heuristic in `plan.rs`.
    Track,
}

impl SemanticCapability {
    /// Guess the capability from a HF `pipeline_tag` string.
    /// Returns `None` for unmapped tags — the caller decides
    /// whether that's an error or a passthrough.
    pub fn from_hf_pipeline_tag(tag: &str) -> Option<Self> {
        match tag {
            "automatic-speech-recognition" | "audio-transcription" => {
                Some(Self::Transcribe)
            }
            "feature-extraction" | "sentence-similarity" => Some(Self::Embed),
            "image-classification" | "text-classification" => Some(Self::Classify),
            // Text-side NER — token-classification and zero-shot.
            // Routes to `gliner-component` / `tegmentum:ai/ner`.
            "token-classification" | "zero-shot-classification" => Some(Self::Ner),
            // Image object-detection.  Routes to `detect-component` /
            // `tegmentum:ai/vision`.
            "object-detection" => Some(Self::Detect),
            "text-generation" | "text2text-generation" => Some(Self::Generate),
            // OCR-shaped tasks — TrOCR-style vision-encoder-decoder
            // (`image-to-text`) alongside classical OCR pipelines.  The
            // routing table for Recognize currently points at
            // ocr-tesseract-adapter which is tesseract-shape only; a
            // VED sub-branch is the next slice.
            "image-to-text" => Some(Self::Recognize),
            // Segmentation — dense-mask family.  Both HF tags
            // ("image-segmentation" is the classical semantic-seg
            // signal; "mask-generation" is the newer SAM/SAM-2
            // signal) route to the same segment-component.
            "image-segmentation" | "mask-generation" => Some(Self::Segment),
            // Depth-Anything / DPT / MiDaS cards.  Flow / regression
            // don't have canonical HF pipeline tags; those route
            // via `card.rs`'s architecture heuristic + `plan.rs`'s
            // repo-hint sub-branch.
            "depth-estimation" => Some(Self::Estimate),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hf_pipeline_tag_map_covers_the_expected_tags() {
        // Whisper's tag.
        assert_eq!(
            SemanticCapability::from_hf_pipeline_tag("automatic-speech-recognition"),
            Some(SemanticCapability::Transcribe),
        );
        // A couple of embed variants.
        assert_eq!(
            SemanticCapability::from_hf_pipeline_tag("feature-extraction"),
            Some(SemanticCapability::Embed),
        );
        assert_eq!(
            SemanticCapability::from_hf_pipeline_tag("sentence-similarity"),
            Some(SemanticCapability::Embed),
        );
        // Unknown tag returns None.
        assert!(SemanticCapability::from_hf_pipeline_tag("unknown").is_none());
    }

    #[test]
    fn segment_and_depth_pipeline_tags_map() {
        // SAM-2 / Mask2Former cards declare one of these two.
        assert_eq!(
            SemanticCapability::from_hf_pipeline_tag("image-segmentation"),
            Some(SemanticCapability::Segment),
        );
        assert_eq!(
            SemanticCapability::from_hf_pipeline_tag("mask-generation"),
            Some(SemanticCapability::Segment),
        );
        // Depth-Anything / DPT / MiDaS cards.
        assert_eq!(
            SemanticCapability::from_hf_pipeline_tag("depth-estimation"),
            Some(SemanticCapability::Estimate),
        );
    }
}
