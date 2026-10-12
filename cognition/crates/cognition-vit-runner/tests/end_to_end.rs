//! End-to-end integration tests for cognition-vit-runner.
//!
//! Two shapes:
//!
//!   1. **Mock guest smoke test** — reads
//!      `dist/image-classification.vit.mock.wasm` (built by
//!      `scripts/build-image-classification-vit-component.sh`).
//!      No model dir, no ORT satisfier hit. Proves the
//!      wasmtime instantiate + val-based classify invocation
//!      + result decode all wire together against a known
//!      deterministic guest. Self-skips when the wasm isn't
//!      on disk.
//!
//!   2. **Real ORT guest end-to-end** — reads
//!      `dist/image-classification.vit.wasm` (built by
//!      `scripts/build-image-classification-vit-component-ort.sh`)
//!      + wires host:onnx-runtime against a real ViT model
//!      from a preopen dir. Self-skips when either the wasm
//!      or `COGNITION_VIT_TEST_MODEL_DIR` are absent.
//!
//! Matching the shape cognition-llama-runtime-host's
//! `tests/end_to_end.rs` uses for its GGUF-fixture skip.

use std::path::PathBuf;

use cognition_vit_runner::{ClassScore, Runner};

fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR points at crates/cognition-vit-runner;
    // go up two levels to reach the workspace root.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent().map(|q| q.to_path_buf()))
        .expect("cargo manifest dir has a parent")
}

fn skip(reason: &str) {
    eprintln!("SKIP: {reason}");
}

/// Synthetic pixel tensor — flat NCHW of ones (all pixels
/// max, all channels max) at 4x4. Enough surface for the mock
/// guest to seed its top-K synthesis; enough for the ORT
/// guest to run a real classify.
fn synthetic_pixels(height: u32, width: u32) -> Vec<f32> {
    vec![1.0; (height as usize) * (width as usize) * 3]
}

#[test]
fn mock_guest_classify_or_skip() {
    let wasm_path = workspace_root().join("dist/image-classification.vit.mock.wasm");
    if !wasm_path.is_file() {
        skip(&format!(
            "{} missing — run scripts/build-image-classification-vit-component.sh",
            wasm_path.display()
        ));
        return;
    }
    let runner = Runner::from_file(&wasm_path).expect("Runner::from_file");
    let pixels = synthetic_pixels(4, 4);
    let scores = runner
        .classify(pixels, 4, 4, Some(3))
        .expect("classify against mock guest");
    assert_eq!(scores.len(), 3, "expected top-3, got {}", scores.len());
    // Mock guest emits geometric-decay scores descending.
    for pair in scores.windows(2) {
        assert!(
            pair[0].score >= pair[1].score,
            "scores not descending: {} then {}",
            pair[0].score,
            pair[1].score
        );
    }
    // Every score bounded [0, 1].
    for s in &scores {
        assert!(s.score >= 0.0 && s.score <= 1.0, "score out of range: {}", s.score);
    }
}

#[test]
fn mock_guest_classify_default_top_k_or_skip() {
    let wasm_path = workspace_root().join("dist/image-classification.vit.mock.wasm");
    if !wasm_path.is_file() {
        skip(&format!("{} missing", wasm_path.display()));
        return;
    }
    let runner = Runner::from_file(&wasm_path).expect("Runner::from_file");
    let pixels = synthetic_pixels(4, 4);
    // None → mock guest's DEFAULT_TOP_K = 5.
    let scores = runner
        .classify(pixels, 4, 4, None)
        .expect("classify against mock guest with default top-k");
    assert_eq!(scores.len(), 5, "expected default top-5, got {}", scores.len());
}

#[test]
fn mock_guest_shape_mismatch_errors_or_skip() {
    let wasm_path = workspace_root().join("dist/image-classification.vit.mock.wasm");
    if !wasm_path.is_file() {
        skip(&format!("{} missing", wasm_path.display()));
        return;
    }
    let runner = Runner::from_file(&wasm_path).expect("Runner::from_file");
    // 4x4x3 = 48 expected; hand 10 → runner rejects before
    // calling the guest.
    let err = runner
        .classify(vec![0.5; 10], 4, 4, Some(5))
        .expect_err("should fail on shape mismatch");
    let s = format!("{err}");
    assert!(s.contains("pixel_data"), "unexpected err: {s}");
}

#[test]
fn ort_guest_classify_or_skip() {
    let wasm_path = workspace_root().join("dist/image-classification.vit.wasm");
    if !wasm_path.is_file() {
        skip(&format!(
            "{} missing — run scripts/build-image-classification-vit-component-ort.sh",
            wasm_path.display()
        ));
        return;
    }
    let Some(model_dir) = std::env::var_os("COGNITION_VIT_TEST_MODEL_DIR")
        .map(PathBuf::from)
    else {
        skip(
            "COGNITION_VIT_TEST_MODEL_DIR unset — set to a dir containing \
             model.onnx. In CI this is populated automatically via \
             `cargo run --features fetch --bin cognition-model-fetch` \
             against google/mobilenet_v2_1.0_224 (14 MB, Apache-2.0, \
             same [1,3,224,224]→[1,1000] shape as HF ViT).",
        );
        return;
    };
    if !model_dir.join("model.onnx").is_file() {
        skip(&format!(
            "{}/model.onnx missing",
            model_dir.display()
        ));
        return;
    }

    let runner = Runner::from_file(&wasm_path)
        .expect("Runner::from_file")
        .with_model_dir(&model_dir);

    // ViT-base-patch16-224 expects 224x224x3 input. Synthetic
    // all-ones tensor won't produce a meaningful prediction
    // but the run itself proves the wire works — ORT session
    // loads, host:onnx-runtime satisfies the guest's call,
    // logits come back, top-K decodes.
    let pixels = synthetic_pixels(224, 224);
    let scores = runner
        .classify(pixels, 224, 224, Some(5))
        .expect("classify against ORT guest");

    assert_eq!(scores.len(), 5, "expected top-5, got {}", scores.len());
    // Scores must be sorted descending (guest sorts after softmax).
    for pair in scores.windows(2) {
        assert!(
            pair[0].score >= pair[1].score,
            "scores not descending: {} then {}",
            pair[0].score,
            pair[1].score
        );
    }
    // Softmax → sum bounded ≤ 1.0 across top-5 (rest of
    // 1000-class distribution absorbs the remainder).
    let total: f32 = scores.iter().map(|s| s.score).sum();
    assert!(total > 0.0 && total <= 1.0, "top-5 sum out of range: {total}");
    // ImageNet has 1000 classes; every label_id must fit.
    for s in &scores {
        assert!(s.label_id < 1000, "label_id {} out of ImageNet range", s.label_id);
    }
}

// Ensure the ClassScore type is exported + Clone-able for
// downstream consumers.
#[test]
fn class_score_type_is_public() {
    let s = ClassScore { label_id: 42, score: 0.5 };
    let cloned = s.clone();
    assert_eq!(cloned.label_id, 42);
}

// ── wasi:nn guest-inference variant (deferred post-migration) ──

/// Pre-migration this test drove the
/// `cognition-vit-component-wasi-nn` guest through the same `Runner`
/// as the ORT guest, with the `cognition-wasi-nn-native-host`
/// satisfier wired alongside `host:onnx-runtime`. The ADR-0029 arc
/// migration (2026-10-11) swapped the Runner's raw wasmtime stack
/// for `wasmos_runtime_select::SelectedSyncRuntime`, which has no
/// `wasi:nn` satisfier in the abstraction surface yet.  The
/// guest-inference variant is deferred pending that surface — the
/// test stays here as a tracker + unconditionally self-skips so the
/// test suite doesn't blow up on hosts where the wasm artefact + the
/// `COGNITION_VIT_TEST_MODEL_DIR` fixture are both present.
#[test]
fn wasi_nn_guest_classify_or_skip() {
    skip(
        "wasi:nn guest-inference variant deferred post-ADR-0029 migration \
         (2026-10-11) — no wasi:nn satisfier on the abstraction surface yet. \
         Follow-on: expose wasi:nn through wasmos_runtime_api::HostImports + \
         restore this test.",
    );
}
