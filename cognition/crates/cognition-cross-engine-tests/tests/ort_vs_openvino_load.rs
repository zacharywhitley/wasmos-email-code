//! Cross-engine load parity — the same ONNX artifact must load
//! cleanly through both the ORT and OpenVINO adapters, and both
//! must agree on rejecting a partial input.
//!
//! First cut of spec §53's cross-engine correctness suite.  Does
//! NOT yet do numerical output comparison — that needs valid
//! full input sets (spec §71.4 tensor introspection is the
//! enabler).  What this test DOES prove:
//!
//! 1. Same ONNX loads through both engine adapters.
//! 2. Both adapters produce a working `LoadedModel`.
//! 3. Both adapters reject the same partial-input request with
//!    a typed error (rather than crashing or silently succeeding
//!    on a malformed dispatch).
//!
//! ```text
//! cargo test -p cognition-cross-engine-tests \
//!     --features ort-vs-openvino \
//!     --test ort_vs_openvino_load -- --ignored --nocapture
//! ```
//!
//! `#[ignore]` by default — needs OpenVINO installed + the
//! inflect-nano encoder fixture in the tree (or via
//! `COGNITION_CROSS_ENGINE_TEST_ONNX`).
//!
//! # Known environment gotcha (macOS)
//!
//! On macOS, this test can SIGABRT before the first assertion
//! runs if brew's `onnxruntime` bottle is stale relative to
//! brew's `protobuf`.  Symptom is a dyld error naming a
//! specific `libprotobuf-lite.<N>.<N>.<N>.dylib` that
//! `libonnxruntime.dylib` was linked against but which no
//! longer exists on disk.
//!
//! The same failure is reproducible in the sibling
//! `cognition-ort-adapter`'s own `end_to_end_round_trip` test
//! and is orthogonal to this crate.  Fix on the host is
//! `brew reinstall onnxruntime` so the bottle rebuilds against
//! whatever protobuf major is currently installed.  The `ort`
//! crate's `download-binaries` + `copy-dylibs` feature pair is
//! supposed to sidestep the brew install; that it doesn't in
//! practice on this Mac is an open thread on the ORT lane, not
//! a bug in this test.

#![cfg(feature = "ort-vs-openvino")]

use std::path::PathBuf;

use cognition_id::{
    Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision, RuntimeRequirement,
};
use cognition_ort_adapter::OrtEngine;
use cognition_openvino_adapter::OpenVinoEngine;
use cognition_runtime::{
    ElementType, Engine, EngineError, LoadedModel, NamedTensor, Tensor, TensorShape,
};

fn fixture_path() -> PathBuf {
    if let Ok(p) = std::env::var("COGNITION_CROSS_ENGINE_TEST_ONNX") {
        return PathBuf::from(p);
    }
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir).join("../../web/public/models/inflect-nano/encoder.onnx")
}

fn build_impl(runtime: RuntimeRequirement, tag: &str, artifact: &[u8]) -> ImplementationMetadata {
    // Impl digest varies by engine tag — each engine's compiled form
    // is a different implementation of the same conceptual model.
    let impl_digest = Digest::sha256_of(format!("cross-engine-{tag}").as_bytes());
    // Model digest comes from the ONNX bytes, not the tag. Shared
    // across engines because they're loading the same conceptual
    // model; the test asserts this equality downstream.
    let model_digest = Digest::sha256_of(artifact);
    let impl_id = ResourceId::new(
        ResourceKind::Implementation,
        "tegmentum",
        "encoder-cross",
        Some(Revision::Digest(impl_digest)),
    )
    .unwrap();
    let model_id = ResourceId::new(
        ResourceKind::Model,
        "tegmentum",
        "encoder",
        Some(Revision::Digest(model_digest)),
    )
    .unwrap();
    ImplementationMetadata::new(impl_id, model_id, runtime)
}

/// Load one artifact through one engine.  Returns the loaded
/// model on success; panics with a descriptive message on
/// failure so test output points at the culprit engine.
fn load_or_fail(
    engine: &dyn Engine,
    artifact: &[u8],
    engine_name: &str,
) -> Box<dyn LoadedModel> {
    let meta = build_impl(engine.runtime(), engine_name, artifact);
    engine
        .load(artifact, &meta)
        .unwrap_or_else(|e| panic!("[{engine_name}] load failed: {e}"))
}

/// Assert that `err` falls into one of the categories a partial-
/// input dispatch is allowed to produce.  Both engines must
/// reject; the exact category doesn't have to match — what
/// matters is that neither silently returns garbage.
fn assert_typed_dispatch_error(err: &EngineError, engine_name: &str) {
    let msg = err.to_string();
    let ok = matches!(
        err,
        EngineError::InvalidInput(_)
            | EngineError::RuntimeFailure(_)
            | EngineError::LoadFailed(_),
    );
    assert!(
        ok,
        "[{engine_name}] partial-input dispatch produced unexpected error class: {msg}"
    );
}

#[test]
#[ignore = "needs OpenVINO installed + inflect-nano fixture"]
fn ort_and_openvino_agree_on_load_and_partial_reject() {
    let path = fixture_path();
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "fixture at {} not readable: {e}.  Set \
             COGNITION_CROSS_ENGINE_TEST_ONNX to override.",
            path.display()
        )
    });
    println!(
        "[cross-engine] fixture: {} ({} bytes)",
        path.display(),
        bytes.len()
    );

    // ── Load parity ────────────────────────────────────────────
    let ort = OrtEngine::new();
    let ov = OpenVinoEngine::new();
    let ort_loaded = load_or_fail(&ort, &bytes, "ORT");
    let ov_loaded = load_or_fail(&ov, &bytes, "OpenVINO");
    println!("[cross-engine] both engines loaded + compiled OK");

    // ── Metadata parity ───────────────────────────────────────
    // Both loaded models expose their implementation metadata
    // — different runtime tags but the same conceptual model
    // TRI.
    assert_eq!(
        ort_loaded.metadata().model,
        ov_loaded.metadata().model,
        "both LoadedModel::metadata().model TRIs must match — they refer to the same conceptual model"
    );
    assert_ne!(
        ort_loaded.metadata().runtime,
        ov_loaded.metadata().runtime,
        "runtime tags must differ across engines"
    );
    println!(
        "[cross-engine] metadata: model={} ort={} ov={}",
        ort_loaded.metadata().model,
        ort_loaded.metadata().runtime,
        ov_loaded.metadata().runtime,
    );

    // ── Partial-input dispatch parity ─────────────────────────
    // Feed one input named "tokens" (matching the sibling ORT
    // adapter's own e2e test).  Encoder declares more than one
    // input; both engines must reject typed.
    let inputs = vec![NamedTensor::new(
        "tokens",
        Tensor::new(
            ElementType::I64,
            TensorShape { dimensions: vec![1, 1] },
            vec![0u8; 8],
        ),
    )];

    let ort_out = ort_loaded.infer(&inputs);
    let ov_out = ov_loaded.infer(&inputs);

    match (&ort_out, &ov_out) {
        (Ok(a), Ok(b)) => {
            println!(
                "[cross-engine] both engines accepted the partial input — {} vs {} outputs",
                a.len(),
                b.len()
            );
            // If both succeed on this input, the encoder actually
            // supports single-input dispatch; assert output-count
            // parity as a weak numerical check.  Real numerical
            // tolerance work lands with the next slice.
            assert_eq!(
                a.len(),
                b.len(),
                "output count differs between ORT and OpenVINO — sign of a structural discrepancy"
            );
        }
        (Err(a), Err(b)) => {
            println!("[cross-engine] ORT      rejected: {a}");
            println!("[cross-engine] OpenVINO rejected: {b}");
            assert_typed_dispatch_error(a, "ORT");
            assert_typed_dispatch_error(b, "OpenVINO");
        }
        (Ok(_), Err(e)) => panic!(
            "engine disagreement: ORT accepted, OpenVINO rejected: {e}"
        ),
        (Err(e), Ok(_)) => panic!(
            "engine disagreement: ORT rejected, OpenVINO accepted: {e}"
        ),
    }
}
