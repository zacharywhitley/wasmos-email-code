//! Framework-plumbing demo of the B.3 pipeline shape.
//!
//! Holds the composed `TypedPlan` from
//! `cognition_hand_landmark_demo::build_hand_landmark_typed_plan`,
//! runs the six pure-Rust §18 stages (`nms`, `roi-extract`,
//! `resize-normalize`, `landmarks-decode`, `coord-map`,
//! `tracker`) against `cognition-hand-landmark-runtime`, and
//! stubs the two ML stages (palm-detect + landmarks-model)
//! with a centered-box detector + a 21-point grid.  Runs with
//! zero external deps — no composed guests, no weights, no
//! LiteRT toolchain — so the framework-substrate side of B.3
//! is testable in isolation.
//!
//! For real inference, see the sibling
//! `hand_tracker_concrete.rs` example — same
//! `HandTracker` seam, but the two stubs are replaced with
//! `cognition_hand_landmark_runner`'s composed-guest hosts
//! driving the MediaPipe TFLite weights via wasi:nn.
//!
//! Run:
//!
//!     cargo run --example hand_tracker_via_typed_plan -p cognition

use async_trait::async_trait;
use cognition::{track_hands, CognitionError, HandTracker, LandmarkStream};
use cognition_hand_landmark_demo::build_hand_landmark_typed_plan;
use cognition_hand_landmark_runtime as hlm;
use cognition_typed_plan::TypedPlan;
use cognition_vision::{
    BoundingBox, Detection, DetectionList, Image, Landmark, LandmarkList, PixelFormat,
};
use futures_util::{stream, StreamExt};
use std::sync::{Arc, Mutex};

/// A [`HandTracker`] backed by the §18 palm-detect →
/// landmark composition.  Drives every non-ML stage through
/// `cognition-hand-landmark-runtime`; stubs palm-detect +
/// landmarks-model until wasi:nn components exist.
#[derive(Debug)]
struct TypedPlanHandTracker {
    /// Composed §18 pipeline; held to keep component
    /// identities pinned across track invocations.
    plan: TypedPlan,
    /// Previous smoothed landmarks — feeds tracker::run_stateful.
    previous: Mutex<Option<LandmarkList>>,
}

impl TypedPlanHandTracker {
    fn new() -> Self {
        Self {
            plan: build_hand_landmark_typed_plan(),
            previous: Mutex::new(None),
        }
    }

    /// Stub palm-detect: returns a single centered bounding
    /// box covering the middle 50% of the frame.  Real
    /// palm-detect via wasi:nn is a follow-on when the
    /// component + weights land.
    fn stub_palm_detect(&self, frame: &Image) -> DetectionList {
        let w = frame.width as f32;
        let h = frame.height as f32;
        DetectionList {
            detections: vec![Detection {
                bbox: BoundingBox {
                    x: w * 0.25,
                    y: h * 0.25,
                    width: w * 0.5,
                    height: h * 0.5,
                    confidence: 0.9,
                },
                class_id: 0,
                label: "palm".into(),
                score: 0.9,
            }],
        }
    }

    /// Stub landmarks-model: returns a 21-point grid in
    /// RoI-normalized coordinates matching MediaPipe hand
    /// topology count.  Real inference lands with wasi:nn.
    fn stub_landmarks_model(&self, _roi: &Image) -> LandmarkList {
        let landmarks = (0..21)
            .map(|i| {
                // Deterministic grid: 7 columns × 3 rows
                // across [0..1] × [0..1].
                let col = (i % 7) as f32 / 6.0;
                let row = (i / 7) as f32 / 2.0;
                Landmark {
                    x: col,
                    y: row,
                    z: 0.0,
                    visibility: 1.0,
                }
            })
            .collect();
        LandmarkList { landmarks }
    }

    /// Drive one frame through the full §18 pipeline.
    fn process_frame(&self, frame: Image) -> LandmarkList {
        // 1. palm-detect (stub) → raw detections.
        let raw_boxes = self.stub_palm_detect(&frame);
        // 2. nms → deduped detections (real runtime).
        let nms_boxes = hlm::nms::run(raw_boxes, 0.5);
        if nms_boxes.detections.is_empty() {
            return LandmarkList { landmarks: Vec::new() };
        }
        let anchor = nms_boxes.detections[0].bbox;
        // 3. roi-extract → cropped image (real runtime).
        let roi = hlm::roi_extract::run(frame, nms_boxes, 0.25);
        // 4. resize-normalize → model input (real runtime).
        let normalized = hlm::resize_normalize::run(
            roi,
            224,
            224,
            &[0.5, 0.5, 0.5],
            &[0.5, 0.5, 0.5],
        );
        // 5. landmarks-model (stub) → raw landmarks in RoI space.
        let raw_landmarks = self.stub_landmarks_model(&normalized);
        // 6. landmarks-decode → z-scaled landmarks (real runtime).
        let decoded = hlm::landmarks_decode::run(raw_landmarks, 1.0);
        // 7. coord-map → source-image space (real runtime).
        let mapped = hlm::coord_map::run(decoded, &anchor);
        // 8. tracker → temporally smoothed (real runtime).
        let mut prev_guard = self.previous.lock().expect("tracker state poisoned");
        let smoothed = match prev_guard.as_ref() {
            Some(prev) => hlm::tracker::run_stateful(prev, mapped, 0.5),
            None => mapped,
        };
        *prev_guard = Some(smoothed.clone());
        smoothed
    }
}

#[async_trait]
impl HandTracker for TypedPlanHandTracker {
    async fn track(
        &self,
        frames: Vec<Image>,
        _model: &str,
        _max_hands: u32,
        _min_score: f32,
    ) -> Result<LandmarkStream, String> {
        if self.plan.plan.components.is_empty() {
            return Err("TypedPlan carries no components — §18 builder broke".into());
        }
        let items: Vec<Result<LandmarkList, CognitionError>> = frames
            .into_iter()
            .map(|f| Ok(self.process_frame(f)))
            .collect();
        Ok(Box::pin(stream::iter(items)))
    }
}

fn synthesize_frame(seed: u8) -> Image {
    Image::new(4, 4, PixelFormat::Rgb8, vec![seed; 4 * 4 * 3]).unwrap()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tracker = Arc::new(TypedPlanHandTracker::new());

    println!(
        "backend plan: {} components, {} bindings, execution_mode = {:?}",
        tracker.plan.plan.components.len(),
        tracker.plan.plan.bindings.len(),
        tracker.plan.execution_mode,
    );

    let frames = (0u8..5).map(synthesize_frame).collect();
    let mut stream = track_hands()
        .backend(tracker)
        .frames(frames)
        .model("hand-landmark")
        .max_hands(2)
        .run()
        .await?;

    let mut n = 0;
    while let Some(item) = stream.next().await {
        let ll = item?;
        n += 1;
        println!("frame {n}: {} landmarks", ll.landmarks.len());
    }
    println!("streamed {n} frames total");
    Ok(())
}
