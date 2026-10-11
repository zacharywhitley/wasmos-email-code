//! End-to-end smoke against a real T5 ONNX export.
//!
//! Gated behind `--features ort-rt` (so the plain workspace check
//! doesn't need the ONNX Runtime dylib) AND on the presence of the
//! env var `COGNITION_T5_TEST_MODEL_DIR`. The env var must point at
//! a directory containing:
//!
//!   * `encoder_model.onnx`
//!   * `decoder_model.onnx`
//!
//! Layout matches HuggingFace's canonical `optimum-onnxruntime`
//! T5 export (e.g. `optimum-cli export onnx --model t5-small
//! --task text2text-generation-with-past t5-small-onnx/`).
//!
//! When the env var is unset (the default in CI + on a fresh
//! workstation checkout), the test PASSES with a stderr "SKIP:
//! ..." line — same pattern
//! `cognition-llama-runtime-host/tests/end_to_end.rs` uses.
//!
//! # What the test asserts (when it runs)
//!
//! * Both `.onnx` artifacts load into `ort::Session`.
//! * `OrtT5Backend::generate_from_ids` returns a `Vec<
//!   GenerationEvent>` terminating with exactly one `Done`.
//! * `OrtT5Backend::embed_from_ids` returns a non-empty
//!   unit-normalized `Vec<f32>` (the pooled encoder state).
//! * `generate` (string-prompt path) errors with a clear
//!   PromptEncode message about the missing tokenizer.

#![cfg(feature = "ort-rt")]

use std::path::PathBuf;

use cognition_t5::{
    ort_rt::{OrtT5Backend, OrtT5Config},
    SamplingOptions, T5Backend,
};

fn model_dir() -> Option<PathBuf> {
    std::env::var_os("COGNITION_T5_TEST_MODEL_DIR").map(PathBuf::from)
}

fn skip(reason: &str) {
    eprintln!("SKIP: {reason}");
}

#[test]
fn ort_t5_backend_end_to_end_or_skip() {
    let Some(dir) = model_dir() else {
        skip("COGNITION_T5_TEST_MODEL_DIR unset — set it to a T5 ONNX export dir to run");
        return;
    };
    let enc_path = dir.join("encoder_model.onnx");
    let dec_path = dir.join("decoder_model.onnx");
    if !enc_path.is_file() {
        skip(&format!("{} missing", enc_path.display()));
        return;
    }
    if !dec_path.is_file() {
        skip(&format!("{} missing", dec_path.display()));
        return;
    }
    let enc_bytes = match std::fs::read(&enc_path) {
        Ok(b) => b,
        Err(e) => {
            skip(&format!("read {}: {e}", enc_path.display()));
            return;
        }
    };
    let dec_bytes = match std::fs::read(&dec_path) {
        Ok(b) => b,
        Err(e) => {
            skip(&format!("read {}: {e}", dec_path.display()));
            return;
        }
    };
    let backend = OrtT5Backend::from_bytes(&enc_bytes, &dec_bytes, OrtT5Config::default())
        .expect("OrtT5Backend::from_bytes");

    // Fake "translate English to German: hello" prompt as pre-
    // encoded ids — the specific values don't matter for the
    // smoke test, only that the shape flows through the whole
    // encoder → decoder pipeline. Real callers pass output from
    // a SentencePiece tokenizer.
    let ids: Vec<u32> = vec![13959, 1566, 12, 2968, 10, 21820, 1];

    let events = backend
        .generate_from_ids(
            &ids,
            &SamplingOptions {
                max_tokens: Some(8),
                ..Default::default()
            },
        )
        .expect("generate_from_ids");
    assert!(!events.is_empty(), "empty events vec");
    // Exactly one Done at the end.
    let done_count = events
        .iter()
        .filter(|e| matches!(e, cognition_t5::GenerationEvent::Done(_)))
        .count();
    assert_eq!(done_count, 1, "expected exactly one Done event");

    let embedding = backend.embed_from_ids(&ids).expect("embed_from_ids");
    assert!(!embedding.is_empty(), "empty embedding");
    let norm = embedding.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!(
        (norm - 1.0).abs() < 1e-4 || norm < 1e-6,
        "expected unit-norm embedding, got {norm}"
    );

    // String-prompt path stays gated on the tokenizer wire-in.
    let err = backend
        .generate("hello", &SamplingOptions::default())
        .expect_err("string-prompt path should error until a tokenizer is wired");
    assert!(
        matches!(err, cognition_t5::BackendError::PromptEncode(_)),
        "expected PromptEncode error, got {err:?}"
    );
}
