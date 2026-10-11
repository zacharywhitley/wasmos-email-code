//! Text-domain type surface for the Cognition Component Pipeline
//! Framework §17 task interfaces.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

/// The WIT package identifier every type in this crate lives
/// under.
pub const PACKAGE: &str = "tegmentum:cognition-text@0.1.0";

/// The WIT interface identifier that carries the types.
pub const INTERFACE: &str = "types";

/// A text input record — a wrapped string with an optional
/// language hint.  Wrapping (rather than just using `String`)
/// keeps the WIT surface stable when the language field lands
/// on later slices.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Text {
    /// The text content.
    pub content: String,
    /// Language code (`"en-US"`, `"ja-JP"`).  Empty when
    /// unknown.
    pub language: String,
}

impl Text {
    /// Build the [`TypeTag`] for a text edge.
    ///
    /// [`TypeTag`]: cognition_pipeline_types::TypeTag
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(PACKAGE, INTERFACE, "text")
    }
}

/// A dense embedding vector.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Embedding {
    /// The embedding vector.  Length = model-defined dimension
    /// (768, 1024, 384, etc.).
    pub values: Vec<f32>,
    /// Model coordinate the embedding came from — consumers
    /// verifying similarity across embeddings compare this.
    pub model: String,
}

impl Embedding {
    /// Build the [`TypeTag`] for an embedding edge.
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(PACKAGE, INTERFACE, "embedding")
    }

    /// Vector dimension.
    pub fn dim(&self) -> usize {
        self.values.len()
    }
}

/// One text-classification hit (spam / sentiment / topic).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TextClassification {
    /// Numeric class id — model argmax.
    pub class_id: u32,
    /// Human-readable label.
    pub label: String,
    /// Confidence in `[0.0, 1.0]`.
    pub score: f32,
}

/// Top-k text-classification result.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TextClassificationList {
    /// Per-hit entries, typically ordered descending by score.
    pub classifications: Vec<TextClassification>,
}

impl TextClassificationList {
    /// Build the [`TypeTag`] for a text-classification-list
    /// edge.
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            PACKAGE,
            INTERFACE,
            "text-classification-list",
        )
    }
}

/// Generation parameters — for `text/generate` (LLM inference).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GenerationParams {
    /// Maximum new tokens to emit.
    pub max_tokens: u32,
    /// Softmax sampling temperature.  `0.0` = greedy.
    pub temperature: f32,
    /// Nucleus sampling threshold.  `1.0` = disabled.
    pub top_p: f32,
    /// Random seed.  `None` = use a runtime-picked seed.
    pub seed: Option<u64>,
}

impl Default for GenerationParams {
    fn default() -> Self {
        Self {
            max_tokens: 128,
            temperature: 0.7,
            top_p: 0.9,
            seed: None,
        }
    }
}

impl GenerationParams {
    /// Build the [`TypeTag`] for a generation-params edge.
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(PACKAGE, INTERFACE, "generation-params")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_default_empty() {
        let t = Text::default();
        assert!(t.content.is_empty());
        assert!(t.language.is_empty());
    }

    #[test]
    fn embedding_dim_reports_length() {
        let e = Embedding {
            values: vec![0.0, 0.0, 0.0],
            model: "e5".into(),
        };
        assert_eq!(e.dim(), 3);
    }

    #[test]
    fn generation_params_default_is_sensible() {
        let g = GenerationParams::default();
        assert_eq!(g.max_tokens, 128);
        assert!((g.temperature - 0.7).abs() < f32::EPSILON);
        assert!((g.top_p - 0.9).abs() < f32::EPSILON);
        assert!(g.seed.is_none());
    }

    #[cfg(feature = "pipeline-types")]
    #[test]
    fn type_tags_pin_package_and_name() {
        assert_eq!(Text::type_tag().name, "text");
        assert_eq!(Embedding::type_tag().name, "embedding");
        assert_eq!(
            TextClassificationList::type_tag().name,
            "text-classification-list",
        );
        assert_eq!(GenerationParams::type_tag().name, "generation-params");
    }
}
