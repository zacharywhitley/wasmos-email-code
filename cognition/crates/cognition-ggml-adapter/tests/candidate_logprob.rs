//! Real-model test for
//! [`LlamaCppBackend::candidate_logprob`] — the scoring
//! primitive powering the Cognition Decision Models'
//! candidate-logits strategy (§8 of the design memo).
//!
//! Opt-in like the other llama.cpp tests: `--features llama-cpp`
//! plus `COGNITION_GGML_TEST_MODEL` pointing at a real GGUF.
//!
//! The assertions are relational, not absolute — an
//! instruction-tuned model at Q8 quantization should assign
//! a **higher** log-probability to the sensible completion
//! ("Paris") than to the nonsense one ("Banana") when asked
//! "The capital of France is".  This is what candidate-logits
//! decision inference relies on, so the test locks the
//! contract at the adapter layer.
//!
//! Developer usage:
//! ```bash
//! COGNITION_GGML_TEST_MODEL=$PWD/fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf \
//!   cargo test -p cognition-ggml-adapter --features llama-cpp \
//!     --test candidate_logprob -- --nocapture
//! ```

#![cfg(feature = "llama-cpp")]

use std::fs;
use std::path::PathBuf;

use cognition_ggml_adapter::gguf::GgufHeader;
use cognition_ggml_adapter::{Backend, LlamaCppBackend};
use cognition_llm::LoadOptions;

fn resolve_model_path() -> Option<PathBuf> {
    std::env::var_os("COGNITION_GGML_TEST_MODEL").map(PathBuf::from)
}

#[test]
fn candidate_logprob_prefers_sensible_completion() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run this test"
        );
        return;
    };
    let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));

    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let header = GgufHeader::parse(&bytes).expect("gguf header parse");
    let model = backend
        .load(&header, &bytes, &LoadOptions::default())
        .expect("load model");

    // Prompt is deliberately un-templated (raw completion
    // shape) — an instruct-model that only produces sensible
    // outputs after a chat template would rank differently.
    // For the pointed geography prompt below, even the
    // SmolLM2-135M base scoring pattern favors " Paris" over
    // " Banana".
    let prompt = "The capital of France is";
    let sensible = " Paris";
    let nonsense = " Banana";

    let lp_sensible = backend
        .candidate_logprob(&model, prompt, sensible)
        .expect("score sensible");
    let lp_nonsense = backend
        .candidate_logprob(&model, prompt, nonsense)
        .expect("score nonsense");

    eprintln!(
        "candidate_logprob: {sensible:?} -> {lp_sensible:.3}, \
         {nonsense:?} -> {lp_nonsense:.3}",
    );

    assert!(
        lp_sensible.is_finite(),
        "sensible logprob non-finite: {lp_sensible}"
    );
    assert!(
        lp_nonsense.is_finite(),
        "nonsense logprob non-finite: {lp_nonsense}"
    );
    // The load-bearing invariant for candidate-logits
    // decision inference: the model must rank sensible
    // completions above nonsense.  If this ever flips on a
    // fixture the test uses, the fixture is wrong (or the
    // model is unusable for decisions).
    assert!(
        lp_sensible > lp_nonsense,
        "expected P({sensible:?}) > P({nonsense:?}); got \
         lp_sensible={lp_sensible:.3}, lp_nonsense={lp_nonsense:.3}",
    );
}

#[test]
fn empty_candidate_returns_zero() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run this test"
        );
        return;
    };
    let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let header = GgufHeader::parse(&bytes).expect("gguf header parse");
    let model = backend
        .load(&header, &bytes, &LoadOptions::default())
        .expect("load model");

    // Contract: empty candidate is vacuously log(1) = 0.0.
    // Cheap to check + protects the guest's "no candidates"
    // edge case.
    let lp = backend
        .candidate_logprob(&model, "anything", "")
        .expect("score empty");
    assert_eq!(lp, 0.0);
}
