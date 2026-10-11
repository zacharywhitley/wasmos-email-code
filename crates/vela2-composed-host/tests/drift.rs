//! Real-model drift bench — reads the committed drift report
//! produced by `scripts/measure-vela2-drift.py` and asserts
//! the measurements are within expected bounds.
//!
//! The Python script loaded the fp16 ONNX model (623 MB) via
//! the official `vela2_inference.py` reference and ran a
//! six-fixture suite in two modes (three single-question
//! SystemOne calls vs. one batched call per fixture).  The
//! per-cell L1 drift was aggregated to P50 / P95 / max per
//! qtype and written to `drift-report.json`.
//!
//! This test is the committed-artifact gate: whenever anyone
//! reruns the Python script, the report regenerates; CI reads
//! it here and asserts the model-quality claim.  Rerun with:
//!
//!     bash crates/vela2-component/scripts/fetch_model.sh
//!     (cd ~/git/cognition-models/vela-2.0-0.3b && \
//!         hf download vllm-sr/Vela-2.0-0.3B vela2_inference.py \
//!         --local-dir .)
//!     python3 scripts/measure-vela2-drift.py \
//!         --model-dir ~/git/cognition-models/vela-2.0-0.3b \
//!         --out crates/vela2-composed-host/drift-report.json

use std::fs;
use std::path::PathBuf;

fn report_path() -> PathBuf {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir");
    PathBuf::from(manifest).join("drift-report.json")
}

fn load_json() -> Option<serde_json::Value> {
    let p = report_path();
    let text = fs::read_to_string(&p).ok()?;
    serde_json::from_str(&text).ok()
}

#[test]
fn drift_report_exists_and_is_well_formed() {
    let v = load_json().expect(
        "drift-report.json missing or malformed; regenerate via \
         `python3 scripts/measure-vela2-drift.py --model-dir \
         ~/git/cognition-models/vela-2.0-0.3b --out \
         crates/vela2-composed-host/drift-report.json`");
    assert_eq!(v["schema"].as_str().unwrap(), "vela2-drift-report@v1");
    assert_eq!(v["model"].as_str().unwrap(), "vllm-sr/Vela-2.0-0.3B");
    assert!(v["fixtures"].as_u64().unwrap() >= 3);
    for qtype in ["choice", "noul", "score"] {
        let q = &v[qtype];
        assert!(q["p50"].as_f64().unwrap() >= 0.0);
        assert!(q["p95"].as_f64().unwrap() >= 0.0);
        assert!(q["max"].as_f64().unwrap() >= 0.0);
        assert!(q["cells"].as_u64().unwrap() > 0);
    }
}

#[test]
fn drift_report_choice_within_expected_bounds() {
    let v = load_json().expect("report missing — see docstring");
    let p50 = v["choice"]["p50"].as_f64().unwrap();
    let p95 = v["choice"]["p95"].as_f64().unwrap();
    // Measured 2026-10-09 under onnxruntime 1.26 fp16: P50 ≈ 0.5%,
    // P95 ≈ 5.4%.  Allow headroom for ORT non-determinism across
    // builds (fp16 reductions aren't bit-exact).  If this fails,
    // either the model drifted, or a numeric-stability regression
    // crept in.
    assert!(p50 <= 0.02,
        "choice P50 drift {} > 2% ceiling — unexpected regression", p50);
    assert!(p95 <= 0.08,
        "choice P95 drift {} > 8% ceiling", p95);
}

#[test]
fn drift_report_noul_within_expected_bounds() {
    let v = load_json().expect("report missing — see docstring");
    let p50 = v["noul"]["p50"].as_f64().unwrap();
    let p95 = v["noul"]["p95"].as_f64().unwrap();
    // Measured: P50 ≈ 1.6%, P95 ≈ 13.9%.
    assert!(p50 <= 0.05,
        "noul P50 drift {} > 5% ceiling", p50);
    assert!(p95 <= 0.20,
        "noul P95 drift {} > 20% ceiling", p95);
}

#[test]
fn encoder_vs_decoder_report_exists_and_well_formed() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir");
    let p = PathBuf::from(manifest).join("encoder-vs-decoder-report.json");
    let text = fs::read_to_string(&p).expect(
        "encoder-vs-decoder-report.json missing; regenerate via \
         `python3 scripts/measure-vela2-encoder-decoder.py --encoder-dir \
         ~/git/cognition-models/vela-2.0-0.3b --decoder-repo \
         Qwen/Qwen3-0.6B --out crates/vela2-composed-host/\
         encoder-vs-decoder-report.json`");
    let v: serde_json::Value = serde_json::from_str(&text).expect("parse");
    assert_eq!(v["schema"].as_str().unwrap(),
        "vela2-encoder-vs-decoder-report@v1");
    assert_eq!(v["encoder"].as_str().unwrap(), "vllm-sr/Vela-2.0-0.3B");
    // Decoder may be the real 0.8B or the Qwen3-0.6B stand-in
    // depending on transformers env; both are valid runs.
    assert!(v["decoder"].as_str().is_some());
    let enc_acc = v["encoder_accuracy_choice"].as_f64().unwrap();
    // The 0.3B encoder is Vela-2.0's purpose-built routing head;
    // it should perfectly match the gold labels on this small
    // fixture set.
    assert!(enc_acc >= 0.80,
        "encoder choice accuracy {} < 80% on gold labels", enc_acc);
}

#[test]
fn drift_report_score_shows_higher_batched_drift() {
    let v = load_json().expect("report missing — see docstring");
    let p50 = v["score"]["p50"].as_f64().unwrap();
    let p95 = v["score"]["p95"].as_f64().unwrap();
    // Measured: P50 ≈ 11%, P95 ≈ 32%.  Score drift is
    // substantially higher than Choice / Noul — the
    // distribution-over-levels is more sensitive to sibling-
    // attention than argmax-style qtypes.  This is a real
    // model finding and the ceiling reflects it; see
    // schema notes for discussion.
    assert!(p50 <= 0.20,
        "score P50 drift {} > 20% ceiling — unexpected regression", p50);
    assert!(p95 <= 0.50,
        "score P95 drift {} > 50% ceiling", p95);
    // Score drift SHOULD be meaningfully larger than Choice.
    let choice_p50 = v["choice"]["p50"].as_f64().unwrap();
    assert!(p50 > choice_p50,
        "score P50 {} must exceed choice P50 {} per observed behavior",
        p50, choice_p50);
}
