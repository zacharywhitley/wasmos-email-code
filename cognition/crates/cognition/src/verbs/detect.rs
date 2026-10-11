//! `detect` — object detection.  A.2.2 target — wired to a
//! caller-supplied [`ObjectDetector`] backend.
//!
//! Same delegation shape as [`super::classify`]: the in-tree
//! detection lane is wasm-component-hosted
//! (`detect-component-wasmos-linked`), so the verb takes a
//! caller-supplied trait implementation.

use crate::error::CognitionError;
use async_trait::async_trait;
use cognition_vision::{DetectionList, Image};
use std::sync::Arc;

/// Object-detection backend.
pub trait ObjectDetector: Send + Sync + std::fmt::Debug {
    /// Detect objects in `image` under `model`.  Backend
    /// applies `score_threshold` + `max_detections`.
    fn detect(
        &self,
        image: &Image,
        model: &str,
        score_threshold: f32,
        max_detections: u32,
    ) -> Result<DetectionList, String>;
}

/// Async convenience wrapper.
#[async_trait]
pub trait AsyncObjectDetector: Send + Sync + std::fmt::Debug {
    async fn detect(
        &self,
        image: &Image,
        model: &str,
        score_threshold: f32,
        max_detections: u32,
    ) -> Result<DetectionList, String>;
}

/// Entry point.
///
/// ```no_run
/// # use std::sync::Arc;
/// # async fn run(d: Arc<dyn cognition::ObjectDetector>) -> Result<(), cognition::CognitionError> {
/// # let img: cognition_vision::Image = todo!();
/// let boxes = cognition::detect()
///     .backend(d)
///     .image(img)
///     .model("yolov8n")
///     .score_threshold(0.4)
///     .run()
///     .await?;
/// # let _ = boxes;
/// # Ok(())
/// # }
/// ```
pub fn detect() -> DetectBuilder {
    DetectBuilder::default()
}

/// Builder for the detect verb.
#[derive(Default, Clone)]
pub struct DetectBuilder {
    backend: Option<DetectBackend>,
    image: Option<Image>,
    model: Option<String>,
    score_threshold: Option<f32>,
    max_detections: Option<u32>,
}

#[derive(Clone)]
enum DetectBackend {
    Sync(Arc<dyn ObjectDetector>),
    Async(Arc<dyn AsyncObjectDetector>),
}

impl std::fmt::Debug for DetectBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sync(_) => f.write_str("Sync(<ObjectDetector>)"),
            Self::Async(_) => f.write_str("Async(<AsyncObjectDetector>)"),
        }
    }
}

impl std::fmt::Debug for DetectBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DetectBuilder")
            .field("backend", &self.backend)
            .field("has_image", &self.image.is_some())
            .field("model", &self.model)
            .field("score_threshold", &self.score_threshold)
            .field("max_detections", &self.max_detections)
            .finish_non_exhaustive()
    }
}

impl DetectBuilder {
    pub fn backend(mut self, backend: Arc<dyn ObjectDetector>) -> Self {
        self.backend = Some(DetectBackend::Sync(backend));
        self
    }

    pub fn async_backend(mut self, backend: Arc<dyn AsyncObjectDetector>) -> Self {
        self.backend = Some(DetectBackend::Async(backend));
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

    /// Minimum score.  Default: 0.5.
    pub fn score_threshold(mut self, threshold: f32) -> Self {
        self.score_threshold = Some(threshold);
        self
    }

    /// Maximum detections to return.  Default: 100.
    pub fn max_detections(mut self, max: u32) -> Self {
        self.max_detections = Some(max);
        self
    }

    /// Execute.
    pub async fn run(self) -> Result<DetectionList, CognitionError> {
        let backend = self
            .backend
            .ok_or(CognitionError::MissingField { field: "backend" })?;
        let image = self.image.ok_or(CognitionError::MissingField { field: "image" })?;
        let model = self.model.ok_or(CognitionError::MissingField { field: "model" })?;
        let score_threshold = self.score_threshold.unwrap_or(0.5);
        let max_detections = self.max_detections.unwrap_or(100);

        match backend {
            DetectBackend::Sync(b) => {
                let model = model.clone();
                tokio::task::spawn_blocking(move || {
                    b.detect(&image, &model, score_threshold, max_detections)
                })
                .await
                .map_err(|e| CognitionError::Custom(format!("detect task panicked: {e}")))?
                .map_err(CognitionError::Custom)
            }
            DetectBackend::Async(b) => b
                .detect(&image, &model, score_threshold, max_detections)
                .await
                .map_err(CognitionError::Custom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_vision::{BoundingBox, Detection, PixelFormat};

    fn sample_image() -> Image {
        Image::new(2, 2, PixelFormat::Rgb8, vec![0; 12]).unwrap()
    }

    #[derive(Debug)]
    struct CountingDetector;
    impl ObjectDetector for CountingDetector {
        fn detect(
            &self,
            _image: &Image,
            _model: &str,
            _score_threshold: f32,
            max_detections: u32,
        ) -> Result<DetectionList, String> {
            let mut detections = Vec::new();
            for i in 0..max_detections {
                detections.push(Detection {
                    class_id: i,
                    label: format!("obj-{i}"),
                    score: 0.9,
                    bbox: BoundingBox {
                        x: 0.0,
                        y: 0.0,
                        width: 1.0,
                        height: 1.0,
                        confidence: 0.9,
                    },
                });
            }
            Ok(DetectionList { detections })
        }
    }

    #[tokio::test]
    async fn missing_backend_surfaces_missing_field() {
        let err = detect()
            .image(sample_image())
            .model("yolov8n")
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "backend" }));
    }

    #[tokio::test]
    async fn missing_image_surfaces_missing_field() {
        let err = detect()
            .backend(Arc::new(CountingDetector))
            .model("yolov8n")
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "image" }));
    }

    #[tokio::test]
    async fn missing_model_surfaces_missing_field() {
        let err = detect()
            .backend(Arc::new(CountingDetector))
            .image(sample_image())
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "model" }));
    }

    #[tokio::test]
    async fn max_detections_flows_to_backend() {
        let out = detect()
            .backend(Arc::new(CountingDetector))
            .image(sample_image())
            .model("yolov8n")
            .max_detections(7)
            .run()
            .await
            .unwrap();
        assert_eq!(out.detections.len(), 7);
    }

    #[tokio::test]
    async fn max_detections_default_is_100() {
        let out = detect()
            .backend(Arc::new(CountingDetector))
            .image(sample_image())
            .model("yolov8n")
            .run()
            .await
            .unwrap();
        assert_eq!(out.detections.len(), 100);
    }
}
