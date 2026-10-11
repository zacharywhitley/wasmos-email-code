//! HuggingFace `config.json` + `preprocessor_config.json` +
//! `tokenizer_config.json` parser — Phase 1 of the
//! importer per `docs/spec/cognition-huggingface-importer.md`.
//!
//! Reads the HF model card bundle into a typed
//! [`HuggingfaceCard`] record.  The parser is intentionally
//! **lossy in the direction of unknown fields**: HF configs
//! carry huge tag-along blobs (generation_config, quantization
//! stanzas, etc.) that no importer cares about at the manifest-
//! generation stage.  Anything unrecognized is dropped rather
//! than triggering a parse error — the importer's job is to
//! pick the load-bearing fields, not to preserve the full
//! bundle byte-for-byte.
//!
//! The Whisper vertical slice (the framework's first target)
//! shapes the field set: `model_type`, `architectures`,
//! `torch_dtype`, `vocab_size`, `sampling_rate`, `pad_token`,
//! `eos_token`.  Other model families (BERT, ViT, MobileNet,
//! LLaMA) add their own fields lazily as the importer grows.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Parsed HuggingFace model card.  A subset of the full HF
/// config surface — records only what the importer needs
/// for pipeline composition + manifest emission.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HuggingfaceCard {
    /// Top-level `config.json` fields.
    pub config: HuggingfaceConfig,

    /// Optional `preprocessor_config.json` — present on
    /// audio + vision models.  Whisper puts its mel-
    /// spectrogram frontend params here.
    pub preprocessor: Option<HuggingfacePreprocessor>,

    /// Optional `tokenizer_config.json` — text-input
    /// models.  Whisper is bilingual, so BPE token
    /// metadata lives here.
    pub tokenizer: Option<HuggingfaceTokenizer>,
}

/// `config.json` — the load-bearing model metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HuggingfaceConfig {
    /// `whisper` / `bert` / `mobilenet` / `llama` / etc.
    /// The importer routes on this — it decides which
    /// Cognition capability the model implements + which
    /// runtime component to compose against.
    #[serde(default)]
    pub model_type: String,

    /// Multiple architectures possible — a config can serve
    /// both `WhisperForConditionalGeneration` and
    /// `WhisperModel`.  Importer picks the first one it
    /// recognizes.
    #[serde(default)]
    pub architectures: Vec<String>,

    /// HF `pipeline_tag` — the task label HF assigns to
    /// the model (e.g. `automatic-speech-recognition`,
    /// `feature-extraction`, `text-generation`).  When
    /// present in the config, [`SemanticCapability::from_hf_pipeline_tag`]
    /// maps it directly.  Falls back to `model_type` /
    /// `architectures` heuristics when absent (many older
    /// configs don't declare it).
    #[serde(default)]
    pub pipeline_tag: Option<String>,

    /// Model precision at export.  Manifest passes this to
    /// the runtime for load-time cast.
    #[serde(default)]
    pub torch_dtype: Option<String>,

    /// Common numeric fields.  Kept as `u32` since HF configs
    /// never exceed that range for these params.
    #[serde(default)]
    pub vocab_size: Option<u32>,
    #[serde(default)]
    pub hidden_size: Option<u32>,
    #[serde(default)]
    pub num_hidden_layers: Option<u32>,
    #[serde(default)]
    pub num_attention_heads: Option<u32>,

    /// EOS + PAD + BOS token ids.  Whisper leans on these
    /// for the transcribe-loop termination logic.
    #[serde(default)]
    pub eos_token_id: Option<u32>,
    #[serde(default)]
    pub pad_token_id: Option<u32>,
    #[serde(default)]
    pub bos_token_id: Option<u32>,

    /// Whisper-specific — `d_model` alongside `hidden_size`
    /// is redundant in newer configs.  Kept explicit here to
    /// document the field split.
    #[serde(default)]
    pub d_model: Option<u32>,
}

/// `preprocessor_config.json` for audio / vision models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HuggingfacePreprocessor {
    /// `WhisperFeatureExtractor` / `ViTImageProcessor` / etc.
    #[serde(default)]
    pub feature_extractor_type: String,

    /// Audio-side: sample rate in Hz.
    #[serde(default)]
    pub sampling_rate: Option<u32>,

    /// Audio-side: mel-spectrogram frontend params.
    #[serde(default)]
    pub n_fft: Option<u32>,
    #[serde(default)]
    pub hop_length: Option<u32>,
    #[serde(default)]
    pub feature_size: Option<u32>,
    #[serde(default)]
    pub n_samples: Option<u32>,

    /// Vision-side: expected input HxW.  ViT + CLIP + etc.
    #[serde(default)]
    pub image_size: Option<u32>,
    #[serde(default)]
    pub image_mean: Option<Vec<f32>>,
    #[serde(default)]
    pub image_std: Option<Vec<f32>>,
}

/// `tokenizer_config.json` for text-input models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HuggingfaceTokenizer {
    /// `WhisperTokenizer` / `BertTokenizer` / `LlamaTokenizer`
    /// / etc.
    #[serde(default)]
    pub tokenizer_class: String,

    /// Model max input length.  The importer emits this
    /// into the manifest so the runtime clips inputs
    /// before dispatch.
    #[serde(default)]
    pub model_max_length: Option<u32>,

    /// Special tokens.  Whisper uses these for
    /// language + task tagging.  Real HF configs may
    /// encode a special token as either a bare string
    /// (`"eos_token": "<|endoftext|>"`) or an `AddedToken`
    /// object (`"eos_token": {"content": "<|endoftext|>", ...}`).
    /// Both shapes deserialize to `Option<String>` via
    /// [`deserialize_token`].
    #[serde(default, deserialize_with = "deserialize_token")]
    pub bos_token: Option<String>,
    #[serde(default, deserialize_with = "deserialize_token")]
    pub eos_token: Option<String>,
    #[serde(default, deserialize_with = "deserialize_token")]
    pub pad_token: Option<String>,
    #[serde(default, deserialize_with = "deserialize_token")]
    pub unk_token: Option<String>,
}

/// Accept either `"<|endoftext|>"` or
/// `{"content": "<|endoftext|>", ...}` and yield the
/// content string.  HuggingFace's `AddedToken` variant is
/// common on newer models (Whisper, Llama-3, Qwen2.5); the
/// bare-string form is common on older BERT-family configs.
///
/// Anything else — number, array, unrecognized object shape
/// missing `content` — decodes to `None` rather than
/// erroring.  The importer treats special-token discovery
/// as best-effort; a missing eos_token doesn't prevent the
/// plan from building.
fn deserialize_token<'de, D>(de: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        Plain(String),
        Object(AddedToken),
        // Null / unrecognized types fall through to None
        // via the outer Option; anything not a string or
        // object still decodes.
        Other(serde_json::Value),
    }

    #[derive(Deserialize)]
    struct AddedToken {
        // AddedToken's canonical field name in HF's
        // tokenizer configs.  Older exports sometimes use
        // `content: null` for the placeholder tokens; we
        // gate on presence + string kind.
        content: Option<String>,
    }

    let opt: Option<Shape> = Option::deserialize(de)?;
    Ok(opt.and_then(|s| match s {
        Shape::Plain(p) => Some(p),
        Shape::Object(a) => a.content,
        Shape::Other(_) => None,
    }))
}

/// Card-parse errors.  Kept small — the parser is lenient
/// on unknown fields; hard errors come from unreadable JSON
/// (a corrupt fetch) or a missing required file (`config.json`).
#[derive(Debug, Error)]
pub enum CardError {
    #[error("config.json parse failed: {0}")]
    ConfigParse(#[source] serde_json::Error),
    #[error("preprocessor_config.json parse failed: {0}")]
    PreprocessorParse(#[source] serde_json::Error),
    #[error("tokenizer_config.json parse failed: {0}")]
    TokenizerParse(#[source] serde_json::Error),
}

impl HuggingfaceCard {
    /// Parse a card bundle from its component JSON strings.
    /// Only `config` is required; the preprocessor + tokenizer
    /// blobs are optional (a decoder-only text-generation
    /// model may ship without a preprocessor, for example).
    pub fn from_json_strings(
        config: &str,
        preprocessor: Option<&str>,
        tokenizer: Option<&str>,
    ) -> Result<Self, CardError> {
        let config: HuggingfaceConfig =
            serde_json::from_str(config).map_err(CardError::ConfigParse)?;
        let preprocessor = match preprocessor {
            Some(s) => Some(
                serde_json::from_str::<HuggingfacePreprocessor>(s)
                    .map_err(CardError::PreprocessorParse)?,
            ),
            None => None,
        };
        let tokenizer = match tokenizer {
            Some(s) => Some(
                serde_json::from_str::<HuggingfaceTokenizer>(s)
                    .map_err(CardError::TokenizerParse)?,
            ),
            None => None,
        };
        Ok(Self { config, preprocessor, tokenizer })
    }

    /// Map the card's model_type / architectures /
    /// pipeline_tag to the framework's
    /// [`crate::SemanticCapability`].  Returns `None` when
    /// the model doesn't map to a known capability — the
    /// importer treats this as an unsupported-model
    /// diagnostic, not a fatal error.
    ///
    /// Resolution order:
    /// 1. `config.pipeline_tag` — HF's canonical task label;
    ///    if present, delegates to
    ///    [`crate::SemanticCapability::from_hf_pipeline_tag`].
    /// 2. `architectures` — pattern-match on class name suffixes.
    /// 3. `model_type` — final fallback.
    pub fn semantic_capability(&self) -> Option<crate::SemanticCapability> {
        use crate::SemanticCapability::*;

        // Fastest path: HF's declared pipeline_tag.  Newer
        // configs uniformly include it; older ones don't.
        if let Some(tag) = self.config.pipeline_tag.as_deref() {
            if let Some(cap) = crate::SemanticCapability::from_hf_pipeline_tag(tag) {
                return Some(cap);
            }
        }

        // Prefer architectures list — it's more specific than
        // model_type.
        for arch in &self.config.architectures {
            if arch.contains("ForConditionalGeneration")
                && self.config.model_type == "whisper"
            {
                return Some(Transcribe);
            }
            if arch.contains("Whisper") {
                return Some(Transcribe);
            }
            if arch.contains("MaskedLM") || arch.contains("SentenceTransformer") {
                return Some(Embed);
            }
            if arch.contains("ForImageClassification") {
                return Some(Classify);
            }
            // Text-side NER — token-classification cards.
            // Routes to gliner-component / tegmentum:ai/ner, not
            // the image-object-detect guest.  See the Ner variant's
            // doc comment for the modality split rationale.
            if arch.contains("ForTokenClassification") || arch.contains("GLiNER") {
                return Some(Ner);
            }
            // Image object-detection — RT-DETR, DETR, YOLOS, OWL-ViT,
            // etc.  Shares the `Detect` capability with text NER but
            // routes to a different runtime component; the routing
            // table's Detect entry needs a modality sub-branch for
            // this class (Phase 1 gap).
            if arch.contains("ForObjectDetection") {
                return Some(Detect);
            }
            // CRAFT / DBNet-family text-region detectors.  Same
            // `Detect` capability (region-in-image) but a different
            // runtime path — heatmap-based rather than YOLO / DETR
            // query-based.  Routes to `text-detect-component` at
            // plan-time.  Some HF exports (Xenova/craft-mlt-25k and
            // its forks) declare `architectures: ["CRAFT"]` or
            // `["DBNet"]` verbatim.
            if arch.contains("CRAFT") || arch.contains("DBNet") {
                return Some(Detect);
            }
            if arch.contains("ForCausalLM") || arch.contains("ForSeq2SeqLM") {
                return Some(Generate);
            }
            // TrOCR-shape VED (ViT encoder + BART/RoBERTa-style decoder)
            // — HF's canonical OCR-transformer.  Different runtime path
            // than tesseract; routing today lands at ocr-tesseract-adapter
            // (a lie for VED cards) — flagged in Phase 1 dogfood.
            if arch.contains("VisionEncoderDecoder") || arch.contains("TrOCR") {
                return Some(Recognize);
            }
            // Segmentation family — SAM / SAM-2 / Mask2Former /
            // Segformer / DeepLabV3 / MaskFormer.  HF's canonical
            // architectures end in `ForImageSegmentation` /
            // `ForInstanceSegmentation` / `ForUniversalSegmentation`,
            // plus SAM-family bare `SamModel` / `Sam2Model`.  All
            // route to segment-component at plan-time.
            if arch.contains("ForImageSegmentation")
                || arch.contains("ForInstanceSegmentation")
                || arch.contains("ForUniversalSegmentation")
                || arch.contains("Mask2Former")
                || arch.contains("SamModel")
                || arch.contains("Sam2Model")
                || arch == "SAM"
                || arch == "SAM2"
            {
                return Some(Segment);
            }
            // Estimate — depth / flow / regression.  Depth-Anything
            // declares `DepthAnythingForDepthEstimation`; DPT ships
            // `DPTForDepthEstimation`; GLPN is `GLPNForDepthEstimation`;
            // MiDaS mirrors DPT.  RAFT / optical-flow cards don't
            // ship canonical HF architectures — those land via
            // `plan.rs`'s repo-hint sub-branch.
            if arch.contains("ForDepthEstimation")
                || arch.contains("DepthAnything")
                || arch.contains("MiDaS")
            {
                return Some(Estimate);
            }
        }

        // Fallback on model_type.
        match self.config.model_type.as_str() {
            "whisper" => Some(Transcribe),
            // BERT family + community forks that expose a
            // sentence/passage embedding surface.  `nomic_bert`
            // (nomic-embed-text-v1.5 lineage) is HF's own custom
            // model_type for its BERT variant — same embed
            // interface as generic BERT.
            "bert" | "roberta" | "distilbert" | "nomic_bert" => Some(Embed),
            "vit" | "resnet" | "mobilenet_v2" => Some(Classify),
            "llama" | "mistral" | "qwen2" => Some(Generate),
            // Image-object-detection HF `model_type`s.
            "rt_detr" | "detr" | "yolos" | "owlvit" | "owlv2" => Some(Detect),
            // CRAFT / DBNet family text-region detectors — heatmap-
            // based, not query-based.  Routes to text-detect-component
            // at plan-time via the same `Detect` capability.
            "craft" | "dbnet" | "text_detect" => Some(Detect),
            // VED-shape OCR / captioning family.
            "vision-encoder-decoder" | "trocr" => Some(Recognize),
            // Segmentation `model_type`s.  SAM/SAM-2 declare `sam`
            // / `sam2`; Mask2Former / Segformer / DeepLabV3 use
            // their own model_type strings.
            "sam" | "sam2" | "mask2former" | "maskformer" | "segformer"
            | "deeplabv3" | "beit" => Some(Segment),
            // Depth-estimate `model_type`s.  DPT / MiDaS / Depth-
            // Anything / GLPN are HF's four canonical depth cards.
            "dpt" | "midas" | "depth_anything" | "glpn" => Some(Estimate),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real Whisper-tiny.en `config.json` fields (trimmed to
    /// what the parser reads).
    const WHISPER_CONFIG: &str = r#"{
        "model_type": "whisper",
        "architectures": ["WhisperForConditionalGeneration"],
        "torch_dtype": "float32",
        "vocab_size": 51864,
        "d_model": 384,
        "num_hidden_layers": 4,
        "num_attention_heads": 6,
        "eos_token_id": 50257,
        "pad_token_id": 50257,
        "bos_token_id": 50257,
        "some_field_the_parser_does_not_know": "should be ignored"
    }"#;

    const WHISPER_PREPROCESSOR: &str = r#"{
        "feature_extractor_type": "WhisperFeatureExtractor",
        "sampling_rate": 16000,
        "n_fft": 400,
        "hop_length": 160,
        "feature_size": 80,
        "n_samples": 480000
    }"#;

    const WHISPER_TOKENIZER: &str = r#"{
        "tokenizer_class": "WhisperTokenizer",
        "model_max_length": 448,
        "bos_token": "<|startoftranscript|>",
        "eos_token": "<|endoftext|>",
        "pad_token": "<|endoftext|>",
        "unk_token": "<|endoftext|>"
    }"#;

    #[test]
    fn parses_whisper_tiny_card() {
        let card = HuggingfaceCard::from_json_strings(
            WHISPER_CONFIG,
            Some(WHISPER_PREPROCESSOR),
            Some(WHISPER_TOKENIZER),
        )
        .expect("parse succeeds");

        assert_eq!(card.config.model_type, "whisper");
        assert_eq!(card.config.architectures, vec!["WhisperForConditionalGeneration"]);
        assert_eq!(card.config.vocab_size, Some(51864));
        assert_eq!(card.config.d_model, Some(384));
        let pre = card.preprocessor.as_ref().unwrap();
        assert_eq!(pre.feature_extractor_type, "WhisperFeatureExtractor");
        assert_eq!(pre.sampling_rate, Some(16000));
        assert_eq!(pre.n_samples, Some(480000));
        let tok = card.tokenizer.as_ref().unwrap();
        assert_eq!(tok.model_max_length, Some(448));
        assert_eq!(tok.bos_token.as_deref(), Some("<|startoftranscript|>"));
    }

    #[test]
    fn whisper_card_maps_to_transcribe_capability() {
        let card = HuggingfaceCard::from_json_strings(WHISPER_CONFIG, None, None)
            .expect("parse succeeds");
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Transcribe),
        );
    }

    #[test]
    fn missing_optional_files_ok() {
        let card = HuggingfaceCard::from_json_strings(WHISPER_CONFIG, None, None)
            .expect("config-only parse succeeds");
        assert!(card.preprocessor.is_none());
        assert!(card.tokenizer.is_none());
    }

    #[test]
    fn unknown_model_type_returns_none() {
        let json = r#"{ "model_type": "unknown-arch", "architectures": [] }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(card.semantic_capability(), None);
    }

    #[test]
    fn empty_config_parses_with_defaults() {
        let card = HuggingfaceCard::from_json_strings("{}", None, None).unwrap();
        assert_eq!(card.config.model_type, "");
        assert!(card.config.architectures.is_empty());
    }

    #[test]
    fn malformed_json_returns_config_parse_error() {
        let err =
            HuggingfaceCard::from_json_strings("{ this is not valid json", None, None)
                .unwrap_err();
        assert!(matches!(err, CardError::ConfigParse(_)));
    }

    #[test]
    fn preprocessor_error_isolated_from_config() {
        let err = HuggingfaceCard::from_json_strings(
            WHISPER_CONFIG,
            Some("{ invalid"),
            None,
        )
        .unwrap_err();
        assert!(matches!(err, CardError::PreprocessorParse(_)));
    }

    #[test]
    fn tokenizer_config_accepts_added_token_object_shape() {
        // Real HF configs (Whisper, Llama-3, Qwen2.5) encode
        // special tokens as {content, single_word, ...}
        // objects, not bare strings.  Both shapes must
        // deserialize.
        let json = r#"{
            "tokenizer_class": "WhisperTokenizer",
            "model_max_length": 448,
            "bos_token": {"__type": "AddedToken", "content": "<|endoftext|>", "single_word": false},
            "eos_token": "<|endoftext|>",
            "pad_token": {"content": "<|endoftext|>"},
            "unk_token": null
        }"#;
        let card = HuggingfaceCard::from_json_strings("{}", None, Some(json)).unwrap();
        let tok = card.tokenizer.expect("tokenizer parsed");
        assert_eq!(tok.bos_token.as_deref(), Some("<|endoftext|>"));
        assert_eq!(tok.eos_token.as_deref(), Some("<|endoftext|>"));
        assert_eq!(tok.pad_token.as_deref(), Some("<|endoftext|>"));
        assert!(tok.unk_token.is_none());
    }

    #[test]
    fn pipeline_tag_takes_precedence_over_model_type() {
        // A config that declares pipeline_tag: "text-generation"
        // but has model_type: "bert" (contrived) should route
        // to Generate via the pipeline_tag path — HF's own
        // task labeling wins over the class-name heuristic.
        let json = r#"{
            "model_type": "bert",
            "architectures": [],
            "pipeline_tag": "text-generation"
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Generate),
        );
    }

    #[test]
    fn pipeline_tag_carries_through_the_parser() {
        let json = r#"{
            "model_type": "whisper",
            "architectures": ["WhisperForConditionalGeneration"],
            "pipeline_tag": "automatic-speech-recognition"
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.config.pipeline_tag.as_deref(),
            Some("automatic-speech-recognition")
        );
    }

    #[test]
    fn bert_config_maps_to_embed() {
        let json = r#"{
            "model_type": "bert",
            "architectures": ["BertModel"]
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Embed),
        );
    }

    #[test]
    fn llama_config_maps_to_generate() {
        let json = r#"{
            "model_type": "llama",
            "architectures": ["LlamaForCausalLM"]
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Generate),
        );
    }

    #[test]
    fn craft_architecture_maps_to_detect() {
        // Xenova/craft-mlt-25k-style export: declares CRAFT via
        // architecture name.  Card-level path must land on Detect
        // so plan.rs's sub-branch can route to text-detect-component.
        let json = r#"{
            "model_type": "craft",
            "architectures": ["CRAFT"]
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Detect),
        );
    }

    #[test]
    fn craft_model_type_only_maps_to_detect() {
        // Some CRAFT exports declare only `model_type: "craft"`
        // without an `architectures` list.  Fallback path
        // must still land on Detect.
        let json = r#"{"model_type": "craft"}"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Detect),
        );
    }

    #[test]
    fn sam2_architecture_maps_to_segment() {
        // facebook/sam2-hiera-large ships `Sam2Model` architecture.
        let json = r#"{
            "model_type": "sam2",
            "architectures": ["Sam2Model"]
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Segment),
        );
    }

    #[test]
    fn mask2former_architecture_maps_to_segment() {
        // facebook/mask2former-swin-base-coco-instance and
        // siblings declare `Mask2FormerForUniversalSegmentation`.
        let json = r#"{
            "model_type": "mask2former",
            "architectures": ["Mask2FormerForUniversalSegmentation"]
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Segment),
        );
    }

    #[test]
    fn depth_anything_architecture_maps_to_estimate() {
        // depth-anything/Depth-Anything-V2-Small declares
        // `DepthAnythingForDepthEstimation`.
        let json = r#"{
            "model_type": "depth_anything",
            "architectures": ["DepthAnythingForDepthEstimation"]
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Estimate),
        );
    }

    #[test]
    fn dpt_architecture_maps_to_estimate() {
        // Intel/dpt-large declares `DPTForDepthEstimation`.
        let json = r#"{
            "model_type": "dpt",
            "architectures": ["DPTForDepthEstimation"]
        }"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Estimate),
        );
    }

    #[test]
    fn sam_model_type_only_maps_to_segment() {
        // SAM cards without an architectures list fall back on
        // model_type = "sam".
        let json = r#"{"model_type": "sam"}"#;
        let card = HuggingfaceCard::from_json_strings(json, None, None).unwrap();
        assert_eq!(
            card.semantic_capability(),
            Some(crate::SemanticCapability::Segment),
        );
    }
}
