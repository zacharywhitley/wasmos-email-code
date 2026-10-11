//! Phase 7 opener — planner integration proof.
//!
//! Runs the same MobileNetV2 fixture through both ORT and
//! OpenVINO, records warm p50 latencies into a
//! `cognition_openvino_adapter::PerfDatabase`, then asks the
//! planner to pick the winner. Demonstrates the full loop
//! spec §65.7 requires: candidate generation + engine scoring
//! + benchmark storage + selection.
//!
//! ```text
//! cargo test -p cognition-cross-engine-tests \
//!     --features ort-vs-openvino \
//!     --test ort_vs_openvino_planner \
//!     -- --ignored --nocapture
//! ```
//!
//! # Fixture
//!
//! `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx`
//! (14 MB). Override with `COGNITION_MOBILENET_ONNX=<path>`.

#![cfg(feature = "ort-vs-openvino")]

use std::path::PathBuf;
use std::time::Instant;

use cognition_id::{
    Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision, RuntimeRequirement,
};
use cognition_openvino_adapter::{OpenVinoEngine, PerfDatabase, PlannerKey};
use cognition_ort_adapter::OrtEngine;
use cognition_runtime::{ElementType, Engine, NamedTensor, Tensor, TensorShape};

const WARM_ITERATIONS: usize = 10;

fn fixture_path() -> PathBuf {
    if let Ok(p) = std::env::var("COGNITION_MOBILENET_ONNX") {
        return PathBuf::from(p);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(format!(
        "{home}/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx"
    ))
}

fn build_impl(runtime: RuntimeRequirement, tag: &str) -> ImplementationMetadata {
    let d = Digest::sha256_of(format!("planner-{tag}").as_bytes());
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
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let k = ((values.len() as f64 - 1.0) * p).round() as usize;
    values[k]
}

fn model_digest_of(bytes: &[u8]) -> String {
    let d = Digest::sha256_of(bytes);
    format!("sha256:{}", d)
}

#[test]
#[ignore = "requires OpenVINO install + MobileNetV2 fixture"]
fn planner_picks_lower_median_latency_between_ort_and_openvino() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "fixture at {} not readable: {e}. Set \
             COGNITION_MOBILENET_ONNX to override.",
            path.display()
        )
    });
    let digest = model_digest_of(&bytes);
    println!(
        "[planner] fixture: {} ({} bytes, {digest})",
        path.display(),
        bytes.len(),
    );

    let mut db = PerfDatabase::new();
    let input = synthetic_input();

    // ── Bench ORT ────────────────────────────────────────────
    let ort = OrtEngine::new();
    let ort_loaded = ort
        .load(&bytes, &build_impl(ort.runtime(), "ort"))
        .expect("[ORT] load");
    // Cold warmup — first infer includes kernel priming.
    let _ = ort_loaded.infer(std::slice::from_ref(&input)).expect("ort cold");
    let mut ort_samples = Vec::with_capacity(WARM_ITERATIONS);
    for _ in 0..WARM_ITERATIONS {
        let t0 = Instant::now();
        let _ = ort_loaded.infer(std::slice::from_ref(&input)).expect("ort warm");
        ort_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let ort_key = PlannerKey {
        engine_id: "cognition:ort".into(),
        device: "CPU".into(),
        model_digest: digest.clone(),
    };
    for s in &ort_samples {
        db.record(ort_key.clone(), *s);
    }
    let ort_p50 = percentile(ort_samples, 0.50);
    println!("[planner] ORT      p50={ort_p50:.2}ms recorded");

    // ── Bench OpenVINO ───────────────────────────────────────
    let ov = OpenVinoEngine::new();
    let ov_loaded = ov
        .load(&bytes, &build_impl(ov.runtime(), "openvino"))
        .expect("[OpenVINO] load");
    let _ = ov_loaded.infer(std::slice::from_ref(&input)).expect("ov cold");
    let mut ov_samples = Vec::with_capacity(WARM_ITERATIONS);
    for _ in 0..WARM_ITERATIONS {
        let t0 = Instant::now();
        let _ = ov_loaded.infer(std::slice::from_ref(&input)).expect("ov warm");
        ov_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let ov_key = PlannerKey {
        engine_id: "cognition:openvino".into(),
        device: "CPU".into(),
        model_digest: digest.clone(),
    };
    for s in &ov_samples {
        db.record(ov_key.clone(), *s);
    }
    let ov_p50 = percentile(ov_samples, 0.50);
    println!("[planner] OpenVINO p50={ov_p50:.2}ms recorded");

    // ── Ask the planner to pick ─────────────────────────────
    let candidates = vec![ort_key.clone(), ov_key.clone()];
    let winner = db.pick_best(&candidates).expect("planner picks winner");
    let winner_p50 = db.median_latency(winner).unwrap();
    let loser = if winner == &ort_key { &ov_key } else { &ort_key };
    let loser_p50 = db.median_latency(loser).unwrap();
    println!(
        "[planner] WINNER: {} @ {:.2}ms  (vs {} @ {:.2}ms, {:.2}× faster)",
        winner.engine_id,
        winner_p50,
        loser.engine_id,
        loser_p50,
        loser_p50 / winner_p50
    );

    // Sanity: the pick agrees with the direct comparison.
    if ort_p50 <= ov_p50 {
        assert_eq!(winner, &ort_key, "ORT was faster; planner must pick it");
    } else {
        assert_eq!(winner, &ov_key, "OpenVINO was faster; planner must pick it");
    }
}

#[test]
#[ignore = "requires OpenVINO install + MobileNetV2 fixture"]
fn planner_failure_memory_swaps_winner_on_blocklist() {
    // Set up: record identical samples for both engines,
    // block the naturally-faster one, verify pick flips.
    let mut db = PerfDatabase::new();
    let ort = PlannerKey {
        engine_id: "cognition:ort".into(),
        device: "CPU".into(),
        model_digest: "sha256:test".into(),
    };
    let ov = PlannerKey {
        engine_id: "cognition:openvino".into(),
        device: "CPU".into(),
        model_digest: "sha256:test".into(),
    };
    // OpenVINO is faster (lower ms).
    db.record(ort.clone(), 7.0);
    db.record(ov.clone(), 3.4);

    let candidates = vec![ort.clone(), ov.clone()];
    assert_eq!(db.pick_best(&candidates), Some(&ov));

    // Simulate OpenVINO crashing.
    db.record_failure(ov.clone(), "OpenVINO CPU plugin returned GENERAL_ERROR");
    assert_eq!(
        db.pick_best(&candidates),
        Some(&ort),
        "with OpenVINO blocklisted, planner should fall back to ORT"
    );

    // Clear the failure — planner picks OpenVINO again.
    db.clear_failure(&ov);
    assert_eq!(db.pick_best(&candidates), Some(&ov));
}
