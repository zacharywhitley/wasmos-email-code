//! §47 reproducibility work — warm-inference + compile-model
//! timing benchmark for OpenVinoEngine.
//!
//! Shipped as a `#[test] #[ignore]` (not a criterion bench) so
//! CI + `--all-targets` builds stay lean and the numbers are
//! reproducible with a plain
//! `cargo test --features real-runtime -- --ignored --nocapture`.
//!
//! Emits one line per timed phase in a grep-friendly format so
//! the spike doc can pull numbers in:
//!
//! ```text
//! [ov-bench] phase=compile_model    ms=<N>
//! [ov-bench] phase=cold_inference   ms=<N>
//! [ov-bench] phase=warm_inference_p50    ms=<N>
//! [ov-bench] phase=warm_inference_p90    ms=<N>
//! [ov-bench] phase=warm_inference_mean   ms=<N>
//! ```
//!
//! No performance-regression asserts — the whole point of this
//! test is to surface numbers, not gate on them. A regression
//! guard could be added later once we have a baseline the CI
//! machine reliably reproduces.
//!
//! # Fixture
//!
//! Uses the same MobileNetV2 fixture the cross-engine argmax
//! parity test reaches for: `~/git/onnxruntime-wasm/tests/
//! fixtures/mobilenetv2.onnx`. Override with
//! `COGNITION_MOBILENET_ONNX=<path>`.

#![cfg(feature = "real-runtime")]

use std::path::PathBuf;
use std::time::Instant;

use cognition_id::{
    Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision,
};
use cognition_openvino_adapter::OpenVinoEngine;
use cognition_runtime::{ElementType, Engine, NamedTensor, Tensor, TensorShape};

const WARM_ITERATIONS: usize = 20;

fn fixture_path() -> PathBuf {
    if let Ok(p) = std::env::var("COGNITION_MOBILENET_ONNX") {
        return PathBuf::from(p);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(format!(
        "{home}/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx"
    ))
}

fn build_impl() -> ImplementationMetadata {
    let d = Digest::sha256_of(b"ov-bench-mobilenet");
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
    ImplementationMetadata::new(impl_id, model_id, cognition_id::RuntimeRequirement::new("cognition:openvino"))
}

fn synthetic_input() -> NamedTensor {
    let n = 1 * 3 * 224 * 224;
    NamedTensor::new(
        "data",
        Tensor::new(
            ElementType::F32,
            TensorShape { dimensions: vec![1, 3, 224, 224] },
            vec![0u8; n * 4],
        ),
    )
}

fn percentile(mut values: Vec<f64>, p: f64) -> f64 {
    assert!(!values.is_empty());
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let k = ((values.len() as f64 - 1.0) * p).round() as usize;
    values[k]
}

/// Extract argmax + argmax_value from the first output tensor of
/// a MobileNetV2 inference.  Assumes the output is a
/// contiguous fp32 buffer laid out little-endian (the ONNX Runtime
/// / OpenVINO / TVM adapters all round-trip it that way).
fn extract_argmax(outputs: &[NamedTensor]) -> (usize, f32) {
    assert!(!outputs.is_empty(), "no outputs from infer");
    let bytes = &outputs[0].tensor.data;
    let n = bytes.len() / 4;
    let mut best_i = 0usize;
    let mut best_v = f32::NEG_INFINITY;
    for i in 0..n {
        let v = f32::from_le_bytes([
            bytes[i * 4],
            bytes[i * 4 + 1],
            bytes[i * 4 + 2],
            bytes[i * 4 + 3],
        ]);
        if v > best_v {
            best_v = v;
            best_i = i;
        }
    }
    (best_i, best_v)
}

#[test]
#[ignore = "needs OpenVINO installed + MobileNetV2 fixture; timing output only, no assertions"]
fn openvino_mobilenet_v2_warm_inference_timing() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "MobileNetV2 fixture at {} not readable: {e}. Set \
             COGNITION_MOBILENET_ONNX to override.",
            path.display()
        )
    });
    println!("[ov-bench] fixture bytes={}", bytes.len());

    let engine = OpenVinoEngine::new();
    let meta = build_impl();

    // Phase 1: compile_model.
    let t0 = Instant::now();
    let loaded = engine.load(&bytes, &meta).expect("compile_model");
    let compile_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("[ov-bench] phase=compile_model    ms={compile_ms:.2}");

    // Phase 2: cold inference (first call — includes kernel
    // compile / plugin priming).
    let input = synthetic_input();
    let t0 = Instant::now();
    let cold_outputs = loaded
        .infer(std::slice::from_ref(&input))
        .expect("cold infer");
    let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("[ov-bench] phase=cold_inference   ms={cold_ms:.2}");

    // Extract argmax from the cold-inference output so the
    // aggregator has a correctness gate.  MobileNetV2 outputs
    // one 1000-logit fp32 tensor; the argmax over that vector
    // is the classification the model predicted.  ONNX-fixture
    // gold is `470` (the same class the ort / tvm rows carry).
    let (argmax, argmax_value) = extract_argmax(&cold_outputs);
    println!("[ov-bench] argmax={argmax} argmax_value={argmax_value}");

    // Phase 3: warm inference.
    let mut samples: Vec<f64> = Vec::with_capacity(WARM_ITERATIONS);
    for _ in 0..WARM_ITERATIONS {
        let t0 = Instant::now();
        let _ = loaded.infer(std::slice::from_ref(&input)).expect("warm infer");
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let p50 = percentile(samples.clone(), 0.50);
    let p90 = percentile(samples.clone(), 0.90);
    let min = samples
        .iter()
        .cloned()
        .fold(f64::INFINITY, f64::min);
    let max = samples
        .iter()
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max);

    println!("[ov-bench] phase=warm_inference_p50    ms={p50:.2}");
    println!("[ov-bench] phase=warm_inference_p90    ms={p90:.2}");
    println!("[ov-bench] phase=warm_inference_mean   ms={mean:.2}");
    println!("[ov-bench] phase=warm_inference_min    ms={min:.2}");
    println!("[ov-bench] phase=warm_inference_max    ms={max:.2}");
    println!(
        "[ov-bench] samples: {} iterations of MobileNetV2 [1, 3, 224, 224] f32 on CPU",
        WARM_ITERATIONS
    );

    // Sanity guard: cold >= warm (usually much larger; if it's
    // NOT, something's cached that shouldn't be). Never fails
    // the test — just print a note.
    if cold_ms < p50 {
        println!(
            "[ov-bench] NOTE: cold ({cold_ms:.2} ms) < warm p50 ({p50:.2} ms) — \
             unusual, kernel priming already occurred pre-first-call?"
        );
    }
}
