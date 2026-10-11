//! §41 Transformers.js compatibility facade.
//!
//! Transformers.js consumers work in terms of a `pipeline()`
//! constructor:
//!
//! ```js
//! const pipe = await pipeline('text-classification', 'bert-base-uncased');
//! const out = await pipe('this movie is great');
//! ```
//!
//! This crate projects those pipeline configs onto cognition
//! [`PipelineGraph`]s so downstream consumers get a Cognition-
//! shaped graph they can validate, compile, and run through
//! the same stack.
//!
//! Deliberately shape-first: the emitted graph is a 3-node
//! source → model → sink chain with the right task-interface
//! TypeTags on the edges.  A production consumer would layer a
//! tokenizer / preprocessor / postprocessor around the model
//! node — that's a follow-on slice.
//!
//! [`PipelineGraph`]: cognition_pipeline_validate::PipelineGraph

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use cognition_pipeline_types::TypeTag;

/// The Transformers.js task set this crate projects.
///
/// Names mirror Transformers.js task strings verbatim so a
/// consumer's `pipeline('text-classification')` maps to
/// [`TaskKind::TextClassification`] without translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum TaskKind {
    /// `text-classification` — BERT-style sentiment / topic /
    /// spam classifiers.  Input: text.  Output: classification
    /// list.
    TextClassification,
    /// `text-embedding` — E5, sentence-transformers.  Input:
    /// text.  Output: embedding.
    TextEmbedding,
    /// `text-generation` — LLM inference.  Input: text (prompt)
    /// + generation params.  Output: text.
    TextGeneration,
    /// `image-classification` — ViT, MobileNet.  Input: image.
    /// Output: classification list.
    ImageClassification,
    /// `object-detection` — DETR, YOLO.  Input: image.  Output:
    /// detection list.
    ObjectDetection,
    /// `automatic-speech-recognition` — Whisper, wav2vec.
    /// Input: audio.  Output: transcript.
    AutomaticSpeechRecognition,
    /// `audio-classification` — YAMNet.  Input: audio.  Output:
    /// audio-classification list.
    AudioClassification,
}

impl TaskKind {
    /// Canonical Transformers.js task string ("text-classification"
    /// etc.).
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskKind::TextClassification => "text-classification",
            TaskKind::TextEmbedding => "text-embedding",
            TaskKind::TextGeneration => "text-generation",
            TaskKind::ImageClassification => "image-classification",
            TaskKind::ObjectDetection => "object-detection",
            TaskKind::AutomaticSpeechRecognition => "automatic-speech-recognition",
            TaskKind::AudioClassification => "audio-classification",
        }
    }

    /// Parse from the Transformers.js task string.  Returns
    /// `None` on unknown strings (a future slice may add more
    /// variants).
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "text-classification" => Some(TaskKind::TextClassification),
            "text-embedding" => Some(TaskKind::TextEmbedding),
            "text-generation" => Some(TaskKind::TextGeneration),
            "image-classification" => Some(TaskKind::ImageClassification),
            "object-detection" => Some(TaskKind::ObjectDetection),
            "automatic-speech-recognition" => Some(TaskKind::AutomaticSpeechRecognition),
            "audio-classification" => Some(TaskKind::AudioClassification),
            _ => None,
        }
    }

    /// The input TypeTag for this task — what flows into the
    /// model node.
    pub fn input_tag(&self) -> TypeTag {
        match self {
            TaskKind::TextClassification
            | TaskKind::TextEmbedding
            | TaskKind::TextGeneration => cognition_text_types::Text::type_tag(),
            TaskKind::ImageClassification | TaskKind::ObjectDetection => {
                cognition_vision::Image::type_tag()
            }
            TaskKind::AutomaticSpeechRecognition | TaskKind::AudioClassification => {
                cognition_audio_types::Audio::type_tag()
            }
        }
    }

    /// The output TypeTag for this task — what flows out of the
    /// model node.
    pub fn output_tag(&self) -> TypeTag {
        match self {
            TaskKind::TextClassification => {
                cognition_text_types::TextClassificationList::type_tag()
            }
            TaskKind::TextEmbedding => cognition_text_types::Embedding::type_tag(),
            TaskKind::TextGeneration => cognition_text_types::Text::type_tag(),
            TaskKind::ImageClassification => {
                cognition_vision::ClassificationList::type_tag()
            }
            TaskKind::ObjectDetection => cognition_vision::DetectionList::type_tag(),
            TaskKind::AutomaticSpeechRecognition => {
                cognition_audio_types::Transcript::type_tag()
            }
            TaskKind::AudioClassification => {
                cognition_audio_types::AudioClassificationList::type_tag()
            }
        }
    }

    /// The suggested cognition component id for this task's
    /// model node — used as the model node's `component`
    /// coordinate.
    pub fn model_component_id(&self, model: &str) -> String {
        format!("cognition:{}/{model}", self.as_str())
    }
}

/// One HF-style pipeline config.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TaskConfig {
    /// The task kind.
    pub task: TaskKind,
    /// Model reference — the HF-style `model` field verbatim
    /// (`"bert-base-uncased"`, `"whisper-tiny"`, etc.).
    pub model: String,
}

impl TaskConfig {
    /// Convenience constructor.
    pub fn new(task: TaskKind, model: impl Into<String>) -> Self {
        Self {
            task,
            model: model.into(),
        }
    }
}

/// Project a [`TaskConfig`] onto a 3-node
/// [`cognition_typed_plan::TypedPlan`]: source → model → sink.
///
/// Bindings carry the task's input + output TypeTags in the
/// TypedPlan's `types` side-table so validators see the same
/// wire shape a legacy [`PipelineGraph`] would produce.
///
/// New consumers should call this; [`build`] remains as a
/// deprecated PipelineGraph-returning wrapper for callers that
/// haven't migrated yet.
pub fn build_typed_plan(config: &TaskConfig) -> cognition_typed_plan::TypedPlan {
    use cognition_pipeline_types::EdgeMode;
    use cognition_typed_plan::{BindingRef, TypedPlan};
    use wasmos_compose::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

    let input = config.task.input_tag();
    let output = config.task.output_tag();
    let model_component = config.task.model_component_id(&config.model);
    let source_id = "source".to_string();
    let model_id = "model".to_string();
    let sink_id = "sink".to_string();

    let plan = PlanV1 {
        version: "1".into(),
        root: source_id.clone(),
        components: vec![
            ComponentSpec {
                id: source_id.clone(),
                digest: Vec::new(),
                source: Some(format!(
                    "cognition:transformers-js/source/{}",
                    config.task.as_str()
                )),
            },
            ComponentSpec {
                id: model_id.clone(),
                digest: Vec::new(),
                source: Some(model_component),
            },
            ComponentSpec {
                id: sink_id.clone(),
                digest: Vec::new(),
                source: Some(format!(
                    "cognition:transformers-js/sink/{}",
                    config.task.as_str()
                )),
            },
        ],
        bindings: vec![
            ImportBinding {
                consumer_id: Some(model_id.clone()),
                import_name: "in".into(),
                provider_id: source_id,
                export_name: "out".into(),
                rename: None,
            },
            ImportBinding {
                consumer_id: Some(sink_id),
                import_name: "in".into(),
                provider_id: model_id,
                export_name: "out".into(),
                rename: None,
            },
        ],
        secrets: Vec::new(),
        policy: Policy {
            determinism: DeterminismMode::Audit,
            capabilities: Vec::new(),
            tenant: None,
            limits: ResourceLimits {
                cpu_ms: None,
                memory_bytes: None,
                io_ops: None,
            },
        },
        linkage: LinkageMode::Static,
        explicit_exports: Vec::new(),
    };

    let mut tp = TypedPlan::from_plan(plan);
    // Stamp TypeTags on each binding so validate_typed_plan
    // sees the same wire shape a PipelineGraph would produce.
    for (i, tag) in [input, output].iter().enumerate() {
        let binding = &tp.plan.bindings[i];
        let br = BindingRef::from_binding(binding);
        tp = tp.with_type(br, tag.clone());
    }
    tp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_str_round_trip() {
        for task in [
            TaskKind::TextClassification,
            TaskKind::TextEmbedding,
            TaskKind::TextGeneration,
            TaskKind::ImageClassification,
            TaskKind::ObjectDetection,
            TaskKind::AutomaticSpeechRecognition,
            TaskKind::AudioClassification,
        ] {
            let s = task.as_str();
            assert_eq!(TaskKind::from_str(s), Some(task), "round-trip for {s}");
        }
    }

    #[test]
    fn unknown_task_returns_none() {
        assert!(TaskKind::from_str("nonexistent-task").is_none());
    }

    #[test]
    fn text_classification_input_is_text_output_is_classification_list() {
        assert_eq!(TaskKind::TextClassification.input_tag().name, "text");
        assert_eq!(
            TaskKind::TextClassification.output_tag().name,
            "text-classification-list",
        );
    }

    #[test]
    fn image_classification_input_is_image_output_is_classification_list() {
        assert_eq!(TaskKind::ImageClassification.input_tag().name, "image");
        assert_eq!(
            TaskKind::ImageClassification.output_tag().name,
            "classification-list",
        );
    }

    #[test]
    fn object_detection_output_is_detection_list() {
        assert_eq!(TaskKind::ObjectDetection.output_tag().name, "detection-list");
    }

    #[test]
    fn asr_output_is_transcript() {
        assert_eq!(
            TaskKind::AutomaticSpeechRecognition.output_tag().name,
            "transcript",
        );
    }

    #[test]
    fn model_component_id_includes_task_and_model() {
        let id = TaskKind::TextClassification.model_component_id("bert-base");
        assert_eq!(id, "cognition:text-classification/bert-base");
    }

    #[test]
    fn build_produces_three_component_typed_plan() {
        let config = TaskConfig::new(TaskKind::TextClassification, "bert-base");
        let tp = build_typed_plan(&config);
        assert_eq!(tp.plan.components.len(), 3);
        assert_eq!(tp.plan.bindings.len(), 2);
        assert_eq!(tp.plan.components[0].id, "source");
        assert_eq!(tp.plan.components[1].id, "model");
        assert_eq!(tp.plan.components[2].id, "sink");
    }

    #[test]
    fn built_typed_plan_validates_clean() {
        use cognition_adapter_registry::AdapterRegistry;
        use cognition_component_registry::ComponentRegistry;
        use cognition_pipeline_validate::validate_typed_plan;

        let config = TaskConfig::new(TaskKind::ImageClassification, "vit-base");
        let tp = build_typed_plan(&config);
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.is_clean(), "diagnostics: {:?}", report.diagnostics);
    }

    #[test]
    fn built_typed_plan_carries_correct_edge_tags() {
        use cognition_typed_plan::BindingRef;
        let config = TaskConfig::new(TaskKind::TextEmbedding, "e5-small");
        let tp = build_typed_plan(&config);
        // Binding 0: source → model, tagged with `text`.
        let br0 = BindingRef::from_binding(&tp.plan.bindings[0]);
        assert_eq!(tp.type_of(&br0).unwrap().name, "text");
        // Binding 1: model → sink, tagged with `embedding`.
        let br1 = BindingRef::from_binding(&tp.plan.bindings[1]);
        assert_eq!(tp.type_of(&br1).unwrap().name, "embedding");
    }
}
