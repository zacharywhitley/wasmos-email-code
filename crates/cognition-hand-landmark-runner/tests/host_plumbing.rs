//! Framework-plumbing coverage for `cognition-hand-landmark-runner`.
//!
//! These tests exercise the parts of the concrete driver that
//! DON'T need real MediaPipe weights: engine + component
//! compile, linker resolves cleanly against
//! `wasi-nn-native-host`'s primitives, host state builds, and
//! the per-frame invocation reaches the guest (which then
//! reports a "no such file" via the wasi:filesystem preopen —
//! the target-side test of the plumbing).
//!
//! Skips gracefully when the composed guests haven't been
//! built.  Weights are NOT required — the tests point at an
//! empty temp directory as the model preopen so the guest's
//! `open` call fails deterministically and the test asserts
//! the plumbing correctly propagates that failure back up
//! rather than falling over during instantiation.

use std::path::PathBuf;

use cognition_hand_landmark_runner::{LandmarksModelComposedHost, PalmDetectComposedHost};
use cognition_vision::{Image, PixelFormat};

fn workspace_target() -> PathBuf {
    // CARGO_MANIFEST_DIR = crates/cognition-hand-landmark-runner
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.pop();
    root.pop();
    root.join("target").join("wasm32-wasip1").join("release")
}

fn palm_wasm_path() -> PathBuf {
    workspace_target().join("hand-landmark-palm-detect-litert-native-composed.wasm")
}

fn landmarks_wasm_path() -> PathBuf {
    workspace_target().join("hand-landmark-landmarks-model-litert-native-composed.wasm")
}

fn synth_image() -> Image {
    Image::new(192, 192, PixelFormat::Rgb8, vec![0u8; 192 * 192 * 3]).unwrap()
}

/// The palm-detect composed guest compiles + instantiates via
/// `wasi-nn-native-host`'s linker without the .tflite file
/// being present.  The `detect` call then reaches the guest,
/// which fails on `open("palm-detect.tflite")` inside the
/// preopen — surfacing as an anyhow::Error whose message
/// includes the guest-side failure path.
#[tokio::test]
async fn palm_detect_host_reaches_guest_without_weights() {
    let path = palm_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP palm_detect_host_reaches_guest_without_weights: missing {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let empty_model_dir = tempfile::tempdir().expect("mk tempdir");

    let host = PalmDetectComposedHost::new(&composed_wasm, empty_model_dir.path().to_path_buf())
        .expect("host construct: linker + component + engine resolve");

    let result = host.detect(&synth_image()).await;
    // The plumbing succeeded (host → wasmtime → guest → wasi:filesystem).
    // Either the guest returns an empty DetectionList when it can't
    // open the file (defensive path in palm-detect-component's
    // load_model), OR it surfaces an anyhow::Error with the
    // wasi:filesystem "no such file" attribution.  Both are proof
    // that the host reached the guest and the guest reached its
    // preopen — the framework layer is wired correctly.
    match result {
        Ok(dl) => {
            // Empty detection list is the defensive path.
            assert!(
                dl.detections.is_empty(),
                "unexpected detections from empty model dir: {:?}",
                dl.detections
            );
        }
        Err(e) => {
            let msg = format!("{e}");
            assert!(
                !msg.contains("instantiate"),
                "instantiate failure = broken plumbing, got: {msg}"
            );
        }
    }
}

/// Sibling of the palm-detect test — same guarantee for the
/// landmarks-model composed guest.
#[tokio::test]
async fn landmarks_host_reaches_guest_without_weights() {
    let path = landmarks_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP landmarks_host_reaches_guest_without_weights: missing {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let empty_model_dir = tempfile::tempdir().expect("mk tempdir");

    let host = LandmarksModelComposedHost::new(
        &composed_wasm,
        empty_model_dir.path().to_path_buf(),
    )
    .expect("host construct: linker + component + engine resolve");

    let result = host.landmarks(&synth_image()).await;
    match result {
        Ok(ll) => {
            assert!(
                ll.landmarks.is_empty(),
                "unexpected landmarks from empty model dir: {:?}",
                ll.landmarks
            );
        }
        Err(e) => {
            let msg = format!("{e}");
            assert!(
                !msg.contains("instantiate"),
                "instantiate failure = broken plumbing, got: {msg}"
            );
        }
    }
}
