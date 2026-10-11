//! `classify` — vision classification.  A.2.1 target — wired
//! to a caller-supplied [`ImageClassifier`] backend.
//!
//! # Delegation shape
//!
//! The in-tree wasi-nn image-classify lanes (LiteRT / ORT /
//! ExecuTorch / TVM) run inside wasmtime-hosted wasm
//! components, not as a native Rust API.  This verb defines its
//! own [`ImageClassifier`] trait so any caller can plug their
//! own driver — whether that's a wasmtime host bridging to the
//! wasi-nn-image-classify-smoke component, a native inference
//! library, or a cloud vision service.

use crate::error::CognitionError;
use async_trait::async_trait;
use cognition_vision::{ClassificationList, Image};
use std::sync::Arc;

/// Image-classifier backend.
pub trait ImageClassifier: Send + Sync + std::fmt::Debug {
    /// Classify `image` under `model`.  Returns a
    /// [`ClassificationList`] — the backend is responsible for
    /// applying `top_k` / `score_threshold` filtering.
    fn classify(
        &self,
        image: &Image,
        model: &str,
        top_k: u32,
        score_threshold: f32,
    ) -> Result<ClassificationList, String>;
}

/// Async convenience wrapper.
#[async_trait]
pub trait AsyncImageClassifier: Send + Sync + std::fmt::Debug {
    async fn classify(
        &self,
        image: &Image,
        model: &str,
        top_k: u32,
        score_threshold: f32,
    ) -> Result<ClassificationList, String>;
}

/// Entry point.
///
/// ```no_run
/// # use std::sync::Arc;
/// # async fn run(c: Arc<dyn cognition::ImageClassifier>) -> Result<(), cognition::CognitionError> {
/// # let img: cognition_vision::Image = todo!();
/// let hits = cognition::classify()
///     .backend(c)
///     .image(img)
///     .model("vit-base")
///     .top_k(5)
///     .run()
///     .await?;
/// # let _ = hits;
/// # Ok(())
/// # }
/// ```
pub fn classify() -> ClassifyBuilder {
    ClassifyBuilder::default()
}

/// Builder for the classify verb.
#[derive(Default, Clone)]
pub struct ClassifyBuilder {
    backend: Option<ClassifyBackend>,
    image: Option<Image>,
    model: Option<String>,
    top_k: Option<u32>,
    score_threshold: Option<f32>,
}

#[derive(Clone)]
enum ClassifyBackend {
    Sync(Arc<dyn ImageClassifier>),
    Async(Arc<dyn AsyncImageClassifier>),
}

impl std::fmt::Debug for ClassifyBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sync(_) => f.write_str("Sync(<ImageClassifier>)"),
            Self::Async(_) => f.write_str("Async(<AsyncImageClassifier>)"),
        }
    }
}

impl std::fmt::Debug for ClassifyBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClassifyBuilder")
            .field("backend", &self.backend)
            .field("has_image", &self.image.is_some())
            .field("model", &self.model)
            .field("top_k", &self.top_k)
            .field("score_threshold", &self.score_threshold)
            .finish_non_exhaustive()
    }
}

impl ClassifyBuilder {
    pub fn backend(mut self, backend: Arc<dyn ImageClassifier>) -> Self {
        self.backend = Some(ClassifyBackend::Sync(backend));
        self
    }

    pub fn async_backend(mut self, backend: Arc<dyn AsyncImageClassifier>) -> Self {
        self.backend = Some(ClassifyBackend::Async(backend));
        self
    }

    pub fn image(mut self, image: Image) -> Self {
        self.image = Some(image);
        self
    }

    pub fn model(mut self, name: impl Into<String>) -> Self {
        self.model = Some(name.into());
        self
    }

    /// Maximum entries to return.  Default: 5.
    pub fn top_k(mut self, k: u32) -> Self {
        self.top_k = Some(k);
        self
    }

    /// Minimum score to include.  Default: 0.0.
    pub fn score_threshold(mut self, threshold: f32) -> Self {
        self.score_threshold = Some(threshold);
        self
    }

    /// Execute.
    pub async fn run(self) -> Result<ClassificationList, CognitionError> {
        let backend = self
            .backend
            .ok_or(CognitionError::MissingField { field: "backend" })?;
        let image = self.image.ok_or(CognitionError::MissingField { field: "image" })?;
        let model = self.model.ok_or(CognitionError::MissingField { field: "model" })?;
        let top_k = self.top_k.unwrap_or(5);
        let score_threshold = self.score_threshold.unwrap_or(0.0);

        match backend {
            ClassifyBackend::Sync(b) => {
                let model = model.clone();
                tokio::task::spawn_blocking(move || {
                    b.classify(&image, &model, top_k, score_threshold)
                })
                .await
                .map_err(|e| CognitionError::Custom(format!("classify task panicked: {e}")))?
                .map_err(CognitionError::Custom)
            }
            ClassifyBackend::Async(b) => b
                .classify(&image, &model, top_k, score_threshold)
                .await
                .map_err(CognitionError::Custom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_vision::{Classification, PixelFormat};

    fn sample_image() -> Image {
        Image::new(2, 2, PixelFormat::Rgb8, vec![0; 12]).unwrap()
    }

    #[derive(Debug)]
    struct TopKClassifier;
    impl ImageClassifier for TopKClassifier {
        fn classify(
            &self,
            _image: &Image,
            _model: &str,
            top_k: u32,
            _threshold: f32,
        ) -> Result<ClassificationList, String> {
            let mut classifications = Vec::new();
            for i in 0..top_k {
                classifications.push(Classification {
                    class_id: i,
                    label: format!("class-{i}"),
                    score: 1.0 - (i as f32) * 0.1,
                });
            }
            Ok(ClassificationList { classifications })
        }
    }

    #[tokio::test]
    async fn missing_backend_surfaces_missing_field() {
        let err = classify()
            .image(sample_image())
            .model("vit-base")
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "backend" }));
    }

    #[tokio::test]
    async fn missing_image_surfaces_missing_field() {
        let err = classify()
            .backend(Arc::new(TopKClassifier))
            .model("vit-base")
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "image" }));
    }

    #[tokio::test]
    async fn missing_model_surfaces_missing_field() {
        let err = classify()
            .backend(Arc::new(TopKClassifier))
            .image(sample_image())
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "model" }));
    }

    #[tokio::test]
    async fn top_k_flows_to_backend() {
        let out = classify()
            .backend(Arc::new(TopKClassifier))
            .image(sample_image())
            .model("vit-base")
            .top_k(3)
            .run()
            .await
            .unwrap();
        assert_eq!(out.classifications.len(), 3);
        assert_eq!(out.classifications[0].label, "class-0");
    }

    #[tokio::test]
    async fn top_k_default_is_five() {
        let out = classify()
            .backend(Arc::new(TopKClassifier))
            .image(sample_image())
            .model("vit-base")
            .run()
            .await
            .unwrap();
        assert_eq!(out.classifications.len(), 5);
    }
}
