//! Test-only Cognition impls — deterministic, zero-network,
//! zero-runtime.  Used by the integration scenarios in this
//! crate.

use cognition_capability_api::{
    invoke::InvocationOptions,
    request::{
        ClassifyRequest, DetectRequest, EmbedRequest, GenerateRequest, TransformRequest,
    },
    result::{
        ClassPrediction, Classification, DetectedObject, Detection, Embedding, EmbeddingSpace,
        Normalization,
    },
    value::{Buffer, Tensor, Text, Value},
    CapabilityError, Cognition, Result,
};

/// Canned embedder — maps input text to a pre-declared vector.
pub struct FakeEmbedder {
    map: Vec<(String, Vec<f32>, EmbeddingSpace)>,
}

impl FakeEmbedder {
    /// Build from `(text, vector, space)` pairs.
    pub fn from_pairs(pairs: Vec<(String, Vec<f32>, EmbeddingSpace)>) -> Self {
        Self { map: pairs }
    }
}

impl Cognition for FakeEmbedder {
    fn embed(&self, req: EmbedRequest) -> Result<Embedding> {
        let text = match &req.input {
            Value::Text(t) => t.content.clone(),
            other => {
                return Err(CapabilityError::InputMismatch(format!(
                    "fake embedder: got {:?}",
                    other.modality()
                )))
            }
        };
        for (k, vector, space) in &self.map {
            if k == &text {
                let mut bytes = Vec::with_capacity(vector.len() * 4);
                for f in vector {
                    bytes.extend_from_slice(&f.to_le_bytes());
                }
                return Ok(Embedding {
                    vector: Tensor {
                        data: Buffer::from_vec(bytes),
                        dtype: "f32".into(),
                        shape: vec![vector.len() as u64],
                    },
                    space: space.clone(),
                });
            }
        }
        Err(CapabilityError::Runtime(format!(
            "fake embedder: no canned embedding for {text:?}"
        )))
    }
}

/// Detector that returns a fixed set of DetectedObjects on
/// every call.
pub struct FakeDetector {
    objects: Vec<DetectedObject>,
}

impl FakeDetector {
    /// Build with canned detections.
    pub fn new(objects: Vec<DetectedObject>) -> Self {
        Self { objects }
    }
}

impl Cognition for FakeDetector {
    fn detect(&self, _req: DetectRequest) -> Result<Detection> {
        Ok(Detection {
            objects: self.objects.clone(),
        })
    }
}

/// Classifier that returns one fixed-label prediction per call.
pub struct FakeClassifier {
    label: String,
}

impl FakeClassifier {
    /// Build with a fixed label emitted from every classify
    /// call.
    pub fn fixed_label(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
        }
    }
}

impl Cognition for FakeClassifier {
    fn classify(&self, _req: ClassifyRequest) -> Result<Classification> {
        Ok(Classification {
            predictions: vec![ClassPrediction {
                label: self.label.clone(),
                score: 0.95,
            }],
        })
    }
}

/// Generator that returns fixed text on every generate call.
pub struct FakeGenerator {
    response: String,
}

impl FakeGenerator {
    /// Build with a canned response.
    pub fn new(response: impl Into<String>) -> Self {
        Self {
            response: response.into(),
        }
    }
}

impl Cognition for FakeGenerator {
    fn generate(&self, _req: GenerateRequest) -> Result<Value> {
        Ok(Value::Text(Text {
            content: self.response.clone(),
            language: None,
        }))
    }
}

/// Transformer that echoes a fixed response.
pub struct FakeTransformer {
    response: String,
}

impl FakeTransformer {
    /// Build with a canned response.
    pub fn responding(response: impl Into<String>) -> Self {
        Self {
            response: response.into(),
        }
    }
}

impl Cognition for FakeTransformer {
    fn transform(&self, _req: TransformRequest) -> Result<Value> {
        Ok(Value::Text(Text {
            content: self.response.clone(),
            language: None,
        }))
    }
}

/// Silence the unused-import warning when the module is
/// included but no scenario constructs one of these fakes with
/// specific options.
#[allow(dead_code)]
fn _touch_invocation_options(_o: InvocationOptions) {}
