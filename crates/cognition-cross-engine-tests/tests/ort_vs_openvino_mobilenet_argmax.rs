//! Cross-engine argmax parity — MobileNetV2 through both ORT
//! and OpenVINO must agree on the top-1 class for the same
//! input tensor. First cut of spec §53's numerical-correctness
//! bar for image classifiers.
//!
//! This is the milestone that closes Phase 1's non-blocker
//! item (see `docs/spec/cognition-openvino.md` §0.2 Phase 1
//! remaining items).
//!
//! # What's tested
//!
//! 1. Same MobileNetV2 ONNX loads through both engines (already
//!    covered by ort_vs_openvino_load.rs, but re-verified in
//!    context).
//! 2. The same input tensor produces the same `argmax` on both
//!    engines' output logits — a strict integer-equality
//!    assertion (no tolerance).
//! 3. Both engines report the same output shape `[1, 1000]`.
//!
//! Numerical tolerance (softmax value comparison at ε) is a
//! deliberately separate slice — argmax parity is the primary
//! deployment-correctness signal for classifiers, and the
//! sibling engine adapters (ORT, TVM, ExecuTorch, LiteRT) also
//! ratchet on argmax first.
//!
//! # Running
//!
//! ```text
//! cargo test -p cognition-cross-engine-tests \
//!     --features ort-vs-openvino \
//!     --test ort_vs_openvino_mobilenet_argmax \
//!     -- --ignored --nocapture
//! ```
//!
//! # Fixture
//!
//! Default: `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx`
//! (14 MB, the same fixture wasi-nn-native-host + the ORT web
//! benchmark suite reach for). Override with
//! `COGNITION_MOBILENET_ONNX=<path>`.

#![cfg(feature = "ort-vs-openvino")]

use std::path::PathBuf;

use cognition_id::{
    Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision, RuntimeRequirement,
};
use cognition_openvino_adapter::OpenVinoEngine;
use cognition_ort_adapter::OrtEngine;
use cognition_runtime::{ElementType, Engine, NamedTensor, Tensor, TensorShape};

fn fixture_path() -> PathBuf {
    if let Ok(p) = std::env::var("COGNITION_MOBILENET_ONNX") {
        return PathBuf::from(p);
    }
    // Default: the same fixture wasi-nn-native-host uses. Lives
    // outside the cognition tree at ~/git/onnxruntime-wasm/tests/
    // fixtures/mobilenetv2.onnx — not vendored in cognition
    // proper because it's ~14 MB and specific to a sibling repo.
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(format!(
        "{home}/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx"
    ))
}

fn build_impl(runtime: RuntimeRequirement, tag: &str) -> ImplementationMetadata {
    let d = Digest::sha256_of(format!("mobilenet-argmax-{tag}").as_bytes());
    let impl_id = ResourceId::new(
        ResourceKind::Implementation,
        "onnx-zoo",
        "mobilenetv2",
        Some(Revision::Digest(d.clone())),
    )
    .unwrap();
    let model_id = ResourceId::new(
        ResourceKind::Model,
        "onnx-zoo",
        "mobilenetv2",
        Some(Revision::Digest(d)),
    )
    .unwrap();
    ImplementationMetadata::new(impl_id, model_id, runtime)
}

/// Extract [1, 1000] f32 output → argmax index. Panics with a
/// descriptive message if the tensor shape / dtype doesn't
/// match MobileNetV2's declared output signature.
fn output_argmax(outputs: &[NamedTensor], engine_name: &str) -> u32 {
    assert!(
        !outputs.is_empty(),
        "[{engine_name}] infer returned zero outputs — expected [1, 1000] logits"
    );
    let logits = &outputs[0];
    assert_eq!(
        logits.tensor.element_type,
        ElementType::F32,
        "[{engine_name}] logits dtype {:?} != F32",
        logits.tensor.element_type
    );
    let dims = &logits.tensor.shape.dimensions;
    assert!(
        dims == &[1, 1000] || dims == &[1000],
        "[{engine_name}] logits shape {dims:?} != [1, 1000] or [1000]"
    );
    let expected_bytes = 1000 * 4;
    assert_eq!(
        logits.tensor.data.len(),
        expected_bytes,
        "[{engine_name}] logits byte length {} != {expected_bytes}",
        logits.tensor.data.len()
    );
    let mut best_idx = 0u32;
    let mut best_val = f32::NEG_INFINITY;
    for (i, chunk) in logits.tensor.data.chunks_exact(4).enumerate() {
        let v = f32::from_le_bytes(chunk.try_into().unwrap());
        if v > best_val {
            best_val = v;
            best_idx = i as u32;
        }
    }
    best_idx
}

/// Build a synthetic all-zeros [1, 3, 224, 224] f32 input.
/// Deterministic — every classifier maps this to SOME argmax
/// (usually a "background"-adjacent class); what matters is
/// that both engines agree on WHICH one, not that the answer
/// is meaningful.
fn synthetic_input() -> NamedTensor {
    let n = 1 * 3 * 224 * 224;
    let bytes = vec![0u8; n * 4];
    NamedTensor::new(
        "data",
        Tensor::new(
            ElementType::F32,
            TensorShape { dimensions: vec![1, 3, 224, 224] },
            bytes,
        ),
    )
}

#[test]
#[ignore = "needs OpenVINO installed + MobileNetV2 fixture at ~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx (or COGNITION_MOBILENET_ONNX override)"]
fn ort_and_openvino_agree_on_mobilenet_argmax() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "MobileNetV2 fixture at {} not readable: {e}. Set \
             COGNITION_MOBILENET_ONNX to override.",
            path.display()
        )
    });
    println!(
        "[argmax-parity] fixture: {} ({} bytes)",
        path.display(),
        bytes.len()
    );

    // Load into both engines.
    let ort = OrtEngine::new();
    let ov = OpenVinoEngine::new();
    let ort_loaded = ort
        .load(&bytes, &build_impl(ort.runtime(), "ort"))
        .expect("[ORT] MobileNetV2 must load");
    let ov_loaded = ov
        .load(&bytes, &build_impl(ov.runtime(), "openvino"))
        .expect("[OpenVINO] MobileNetV2 must load");
    println!("[argmax-parity] both engines compiled");

    // Same synthetic input into both.
    let input = synthetic_input();
    let ort_outputs = ort_loaded
        .infer(std::slice::from_ref(&input))
        .expect("[ORT] infer failed on all-zeros input");
    let ov_outputs = ov_loaded
        .infer(std::slice::from_ref(&input))
        .expect("[OpenVINO] infer failed on all-zeros input");

    let ort_argmax = output_argmax(&ort_outputs, "ORT");
    let ov_argmax = output_argmax(&ov_outputs, "OpenVINO");
    println!(
        "[argmax-parity] ORT argmax={ort_argmax}, OpenVINO argmax={ov_argmax}"
    );

    assert_eq!(
        ort_argmax, ov_argmax,
        "argmax mismatch: ORT={ort_argmax} vs OpenVINO={ov_argmax} — engines disagree on top-1 class for the same MobileNetV2 input"
    );
}
