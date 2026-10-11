//! Concrete-driver counterpart of
//! `hand_tracker_via_typed_plan.rs`.
//!
//! Where the sibling example stubs the two ML stages, this
//! one hosts them for real via
//! `cognition-hand-landmark-runner`:
//!
//! - `PalmDetectComposedHost` runs
//!   `dist/hand-landmark-palm-detect-litert-native-composed.wasm`
//!   against `cognition-models/hand-landmark/palm-detect.tflite`.
//! - `LandmarksModelComposedHost` runs the sibling landmarks
//!   composed guest against `landmarks-model.tflite`.
//!
//! The six pure-Rust runtime stages (`nms`, `roi-extract`,
//! `resize-normalize`, `landmarks-decode`, `coord-map`,
//! `tracker`) remain in-process against
//! `cognition-hand-landmark-runtime` — they run cheaply and
//! don't need a wasm hop.
//!
//! ## Run
//!
//! Prereqs:
//!
//!     bash cognition-models/hand-landmark/fetch.sh
//!     bash scripts/native-build.sh build \
//!          -p cognition-hand-landmark-runner --release
//!     bash scripts/compose-hand-landmark-palm-detect-litert-native.sh
//!     bash scripts/compose-hand-landmark-landmarks-model-litert-native.sh
//!
//! Then:
//!
//!     bash scripts/native-build.sh run \
//!          --example hand_tracker_concrete \
//!          -p cognition --release
//!
//! When the composed guests are absent, the example prints a
//! SKIP diagnostic and exits 0 — the framework-side plumbing
//! tests still cover the stub-only sibling.

use async_trait::async_trait;
use cognition::{track_hands, CognitionError, HandTracker, LandmarkStream};
use cognition_hand_landmark_demo::build_hand_landmark_typed_plan;
use cognition_hand_landmark_runner::{
    LandmarksModelComposedHost, PalmDetectComposedHost,
};
use cognition_hand_landmark_runtime as hlm;
use cognition_typed_plan::TypedPlan;
use cognition_vision::{Image, LandmarkList, PixelFormat};
use futures_util::stream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Concrete driver — hosts the two composed §18 ML nodes.
#[derive(Debug)]
struct ConcreteHandTracker {
    plan: TypedPlan,
    palm: PalmDetectComposedHost,
    landmarks: LandmarksModelComposedHost,
    previous: Mutex<Option<LandmarkList>>,
}

impl ConcreteHandTracker {
    fn new(
        palm_wasm: &[u8],
        landmarks_wasm: &[u8],
        model_dir: PathBuf,
    ) -> Result<Self, String> {
        let palm = PalmDetectComposedHost::new(palm_wasm, model_dir.clone())
            .map_err(|e| format!("palm-detect host: {e}"))?;
        let landmarks = LandmarksModelComposedHost::new(landmarks_wasm, model_dir)
            .map_err(|e| format!("landmarks host: {e}"))?;
        Ok(Self {
            plan: build_hand_landmark_typed_plan(),
            palm,
            landmarks,
            previous: Mutex::new(None),
        })
    }

    async fn process_frame(&self, frame: Image) -> Result<LandmarkList, String> {
        // 1. palm-detect (composed wasm) → raw detections.
        let raw_boxes = self
            .palm
            .detect(&frame)
            .await
            .map_err(|e| format!("palm-detect: {e}"))?;
        // 2. nms (pure Rust) → deduped.
        let nms_boxes = hlm::nms::run(raw_boxes, 0.5);
        if nms_boxes.detections.is_empty() {
            return Ok(LandmarkList { landmarks: Vec::new() });
        }
        let anchor = nms_boxes.detections[0].bbox;
        // 3. roi-extract → cropped image.
        let roi = hlm::roi_extract::run(frame, nms_boxes, 0.25);
        // 4. resize-normalize → model input.
        let normalized = hlm::resize_normalize::run(
            roi,
            224,
            224,
            &[0.5, 0.5, 0.5],
            &[0.5, 0.5, 0.5],
        );
        // 5. landmarks-model (composed wasm) → raw landmarks.
        let raw_landmarks = self
            .landmarks
            .landmarks(&normalized)
            .await
            .map_err(|e| format!("landmarks: {e}"))?;
        // 6. landmarks-decode → z-scaled landmarks.
        let decoded = hlm::landmarks_decode::run(raw_landmarks, 1.0);
        // 7. coord-map → source-image space.
        let mapped = hlm::coord_map::run(decoded, &anchor);
        // 8. tracker → temporally smoothed.
        let mut prev_guard = self.previous.lock().expect("tracker state poisoned");
        let smoothed = match prev_guard.as_ref() {
            Some(prev) => hlm::tracker::run_stateful(prev, mapped, 0.5),
            None => mapped,
        };
        *prev_guard = Some(smoothed.clone());
        Ok(smoothed)
    }
}

#[async_trait]
impl HandTracker for ConcreteHandTracker {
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
        let mut items: Vec<Result<LandmarkList, CognitionError>> =
            Vec::with_capacity(frames.len());
        for f in frames {
            match self.process_frame(f).await {
                Ok(ll) => items.push(Ok(ll)),
                Err(e) => items.push(Err(CognitionError::Custom(e))),
            }
        }
        Ok(Box::pin(stream::iter(items)))
    }
}

fn synthesize_frame(seed: u8) -> Image {
    // 192x192 to match palm-detect's input size — the
    // component's pure-Rust resize path still handles other
    // sizes, but 192x192 gives the fastest exercise.
    Image::new(192, 192, PixelFormat::Rgb8, vec![seed; 192 * 192 * 3]).unwrap()
}

fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = crates/cognition
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.pop();
    root.pop();
    root
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace_root();
    let target = root
        .join("target")
        .join("wasm32-wasip1")
        .join("release");
    let palm_path = target.join("hand-landmark-palm-detect-litert-native-composed.wasm");
    let landmarks_path =
        target.join("hand-landmark-landmarks-model-litert-native-composed.wasm");
    let model_dir = root
        .parent()
        .expect("workspace-parent")
        .join("cognition-models")
        .join("hand-landmark");
    let palm_tflite = model_dir.join("palm-detect.tflite");
    let landmarks_tflite = model_dir.join("landmarks-model.tflite");

    for (path, hint) in [
        (
            &palm_path,
            "bash scripts/compose-hand-landmark-palm-detect-litert-native.sh",
        ),
        (
            &landmarks_path,
            "bash scripts/compose-hand-landmark-landmarks-model-litert-native.sh",
        ),
        (&palm_tflite, "bash cognition-models/hand-landmark/fetch.sh"),
        (
            &landmarks_tflite,
            "bash cognition-models/hand-landmark/fetch.sh",
        ),
    ] {
        if !Path::new(path).exists() {
            eprintln!("SKIP hand_tracker_concrete: missing {}", path.display());
            eprintln!("       run: {hint}");
            return Ok(());
        }
    }

    let palm_wasm = std::fs::read(&palm_path)?;
    let landmarks_wasm = std::fs::read(&landmarks_path)?;
    let tracker = Arc::new(
        ConcreteHandTracker::new(&palm_wasm, &landmarks_wasm, model_dir)
            .map_err(|e| format!("build concrete tracker: {e}"))?,
    );

    println!(
        "concrete driver: {} components in plan, {} bindings",
        tracker.plan.plan.components.len(),
        tracker.plan.plan.bindings.len()
    );

    let frames: Vec<Image> = (0u8..3).map(synthesize_frame).collect();
    let mut stream = track_hands()
        .backend(tracker)
        .frames(frames)
        .model("hand-landmark")
        .max_hands(2)
        .run()
        .await?;

    use futures_util::StreamExt;
    let mut n = 0;
    while let Some(item) = stream.next().await {
        let ll = item?;
        n += 1;
        println!("frame {n}: {} landmarks", ll.landmarks.len());
    }
    println!("streamed {n} frames through the concrete driver");
    Ok(())
}
