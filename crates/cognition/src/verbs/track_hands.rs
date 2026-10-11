//! `track_hands` — streaming hand-landmark tracking.  A.2.6
//! target — wired to a caller-supplied [`HandTracker`] backend.
//!
//! Unique among the six verbs in shipping a stream shape:
//! `.run()` returns `impl Stream<Item = Result<LandmarkList, _>>`.
//!
//! The in-tree hand-landmark pipeline composes multiple wasm
//! components (palm-detect → landmark) via `TypedPlan` around
//! the §18 graph; that composition lands as roadmap Track B.3.
//! Until then callers plug their own [`HandTracker`] — which
//! can wrap a live-camera driver, a video decoder, or the
//! (future) `TypedPlan`-composed pipeline once B.3 is wired.

use crate::error::CognitionError;
use async_trait::async_trait;
use cognition_vision::{Image, LandmarkList};
use futures_core::Stream;
use std::pin::Pin;
use std::sync::Arc;

/// Pinned-box stream alias for [`TrackHandsBuilder::run`].
pub type LandmarkStream = Pin<Box<dyn Stream<Item = Result<LandmarkList, CognitionError>> + Send>>;

/// Hand-tracker backend.  Takes a frame stream + tracking
/// parameters, returns a per-frame `LandmarkList` stream.
///
/// Async by construction — the backend owns the timing (frames
/// arrive at whatever rate the source produces them).
#[async_trait]
pub trait HandTracker: Send + Sync + std::fmt::Debug {
    /// Tracker.  `frames` is a batch — a live-camera variant
    /// will get a `frame_source` overload as an A.2.6 follow-on
    /// once real backends land.
    async fn track(
        &self,
        frames: Vec<Image>,
        model: &str,
        max_hands: u32,
        min_detection_score: f32,
    ) -> Result<LandmarkStream, String>;
}

/// Entry point.
///
/// ```no_run
/// # use std::sync::Arc;
/// # async fn run(h: Arc<dyn cognition::HandTracker>) -> Result<(), cognition::CognitionError> {
/// # use futures_util::StreamExt;
/// # let frames: Vec<cognition_vision::Image> = vec![];
/// let mut s = cognition::track_hands()
///     .backend(h)
///     .frames(frames)
///     .model("hand-landmark")
///     .max_hands(2)
///     .run()
///     .await?;
/// while let Some(landmarks) = s.next().await {
///     let _ = landmarks?;
/// }
/// # Ok(())
/// # }
/// ```
pub fn track_hands() -> TrackHandsBuilder {
    TrackHandsBuilder::default()
}

/// Builder for the track_hands verb.
#[derive(Default, Clone)]
pub struct TrackHandsBuilder {
    backend: Option<Arc<dyn HandTracker>>,
    frames: Option<Vec<Image>>,
    model: Option<String>,
    max_hands: Option<u32>,
    min_detection_score: Option<f32>,
}

impl std::fmt::Debug for TrackHandsBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackHandsBuilder")
            .field("has_backend", &self.backend.is_some())
            .field("has_frames", &self.frames.is_some())
            .field("model", &self.model)
            .field("max_hands", &self.max_hands)
            .field("min_detection_score", &self.min_detection_score)
            .finish_non_exhaustive()
    }
}

impl TrackHandsBuilder {
    pub fn backend(mut self, backend: Arc<dyn HandTracker>) -> Self {
        self.backend = Some(backend);
        self
    }

    pub fn frames(mut self, frames: Vec<Image>) -> Self {
        self.frames = Some(frames);
        self
    }

    pub fn model(mut self, name: impl Into<String>) -> Self {
        self.model = Some(name.into());
        self
    }

    /// Maximum hands per frame.  Default: 2.
    pub fn max_hands(mut self, n: u32) -> Self {
        self.max_hands = Some(n);
        self
    }

    /// Minimum palm-detection score.  Default: 0.5.
    pub fn min_detection_score(mut self, s: f32) -> Self {
        self.min_detection_score = Some(s);
        self
    }

    /// Execute.
    pub async fn run(self) -> Result<LandmarkStream, CognitionError> {
        let backend = self
            .backend
            .ok_or(CognitionError::MissingField { field: "backend" })?;
        let frames = self.frames.ok_or(CognitionError::MissingField { field: "frames" })?;
        let model = self.model.ok_or(CognitionError::MissingField { field: "model" })?;
        let max_hands = self.max_hands.unwrap_or(2);
        let min_score = self.min_detection_score.unwrap_or(0.5);

        backend
            .track(frames, &model, max_hands, min_score)
            .await
            .map_err(CognitionError::Custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_vision::{Landmark, PixelFormat};
    use futures_util::{stream, StreamExt};

    fn sample_image() -> Image {
        Image::new(2, 2, PixelFormat::Rgb8, vec![0; 12]).unwrap()
    }

    fn landmarks_with(count: usize) -> LandmarkList {
        LandmarkList {
            landmarks: (0..count)
                .map(|_| Landmark {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    visibility: 1.0,
                })
                .collect(),
        }
    }

    #[derive(Debug)]
    struct EchoTracker;
    #[async_trait]
    impl HandTracker for EchoTracker {
        async fn track(
            &self,
            frames: Vec<Image>,
            _model: &str,
            _max_hands: u32,
            _min_score: f32,
        ) -> Result<LandmarkStream, String> {
            let items: Vec<Result<LandmarkList, CognitionError>> = frames
                .iter()
                .enumerate()
                .map(|(i, _)| Ok(landmarks_with(i + 1)))
                .collect();
            Ok(Box::pin(stream::iter(items)))
        }
    }

    #[derive(Debug)]
    struct BoomTracker;
    #[async_trait]
    impl HandTracker for BoomTracker {
        async fn track(
            &self,
            _frames: Vec<Image>,
            _model: &str,
            _max_hands: u32,
            _min_score: f32,
        ) -> Result<LandmarkStream, String> {
            Err("tracker init failed".into())
        }
    }

    fn assert_missing_field(res: Result<LandmarkStream, CognitionError>, expected: &'static str) {
        match res {
            Ok(_) => panic!("expected MissingField, got Ok"),
            Err(CognitionError::MissingField { field }) => assert_eq!(field, expected),
            Err(other) => panic!("expected MissingField, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn missing_backend_surfaces_missing_field() {
        let res = track_hands()
            .frames(vec![sample_image()])
            .model("hand-landmark")
            .run()
            .await;
        assert_missing_field(res, "backend");
    }

    #[tokio::test]
    async fn missing_frames_surfaces_missing_field() {
        let res = track_hands()
            .backend(Arc::new(EchoTracker))
            .model("hand-landmark")
            .run()
            .await;
        assert_missing_field(res, "frames");
    }

    #[tokio::test]
    async fn missing_model_surfaces_missing_field() {
        let res = track_hands()
            .backend(Arc::new(EchoTracker))
            .frames(vec![sample_image()])
            .run()
            .await;
        assert_missing_field(res, "model");
    }

    #[tokio::test]
    async fn echo_tracker_streams_one_result_per_frame() {
        let frames = vec![sample_image(), sample_image(), sample_image()];
        let mut s = track_hands()
            .backend(Arc::new(EchoTracker))
            .frames(frames)
            .model("hand-landmark")
            .max_hands(1)
            .run()
            .await
            .unwrap();
        let mut sizes = Vec::new();
        while let Some(item) = s.next().await {
            sizes.push(item.unwrap().landmarks.len());
        }
        assert_eq!(sizes, vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn backend_error_surfaces_as_custom() {
        let res = track_hands()
            .backend(Arc::new(BoomTracker))
            .frames(vec![sample_image()])
            .model("hand-landmark")
            .run()
            .await;
        match res {
            Err(CognitionError::Custom(s)) => assert!(s.contains("tracker init failed")),
            other => match other {
                Ok(_) => panic!("expected error, got Ok"),
                Err(e) => panic!("expected Custom, got {e:?}"),
            },
        }
    }
}
