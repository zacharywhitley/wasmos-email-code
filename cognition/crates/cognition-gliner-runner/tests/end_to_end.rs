//! End-to-end integration test for cognition-gliner-runner.
//!
//! Self-skips when the composed guest wasm or the model dir are
//! missing.  When both are present: drives one predict_entities()
//! call through the full stack (wasi:filesystem + host:onnx-runtime
//! + composed tegmentum:tokenizer/tokenizer-source satisfier +
//! gliner-component + real gliner_medium-v2.1 ONNX + tokenizer.json).
//!
//! # Fixture layout
//!
//! `COGNITION_GLINER_TEST_MODEL_DIR` should point at a directory
//! containing:
//!   * model.onnx        (gliner_medium-v2.1 ONNX export)
//!   * tokenizer.json    (DeBERTa v3 SentencePiece tokenizer.json)
//!
//! Locally that lives at
//! `/Users/…/git/cognition-models/gliner_medium-v2.1/onnx/`
//! (both `model.onnx` and `tokenizer.json`).  CI populates it via a
//! curl fetch from HuggingFace + a symlink alias.

use std::path::PathBuf;

use cognition_gliner_runner::Runner;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent().map(|q| q.to_path_buf()))
        .expect("cargo manifest dir has a parent")
}

fn skip(reason: &str) {
    eprintln!("SKIP: {reason}");
}

/// Reference fixture: matches the shape at
/// `crates/gliner-component/tests/fixtures/reference_gliner.json`.
/// Kept ad-hoc so the runner doesn't drag serde on the fixture JSON —
/// this is a native runtime test that only cares about the two
/// invariants below (span count + label match), not the full
/// fixture body.
const REFERENCE_TEXT: &str = "Bill Gates founded Microsoft in Albuquerque in 1975.";
const REFERENCE_LABELS: &[&str] = &["person", "organization", "location", "date"];
const REFERENCE_THRESHOLD: f32 = 0.5;

#[test]
fn gliner_predict_or_skip() {
    let wasm_path = workspace_root().join("target/wasm32-wasip1/release/gliner.composed.wasm");
    if !wasm_path.is_file() {
        skip(&format!(
            "{} missing — run scripts/compose.sh (needs the stringcheese \
             sibling; see the header of scripts/compose.sh for the pack \
             build command)",
            wasm_path.display()
        ));
        return;
    }
    let Some(model_dir) = std::env::var_os("COGNITION_GLINER_TEST_MODEL_DIR")
        .map(PathBuf::from)
    else {
        skip(
            "COGNITION_GLINER_TEST_MODEL_DIR unset — point at a directory containing \
             gliner_medium-v2.1's model.onnx + tokenizer.json (see the module \
             docs at tests/end_to_end.rs for the layout)",
        );
        return;
    };
    for name in ["model.onnx", "tokenizer.json"] {
        let p = model_dir.join(name);
        if !p.is_file() {
            skip(&format!("{} missing at {}", name, p.display()));
            return;
        }
    }

    let runner = Runner::from_file(&wasm_path)
        .expect("Runner::from_file")
        .with_model_dir(&model_dir);

    // Full-parity gate.  With stringcheese's Viterbi-precise
    // slow-path offsets landed (specials-present + Metaspace
    // tokenizers now populate `Encoding::offsets` with source-text
    // byte ranges rather than falling through to the component-side
    // proportional-whitespace synthesizer), the composed stack
    // reproduces the Python `gliner` reference on this sentence
    // exactly: the four reference spans, each within a small score
    // delta.
    let spans = runner
        .predict_entities(
            REFERENCE_TEXT,
            REFERENCE_LABELS,
            Some(REFERENCE_THRESHOLD),
            None,
        )
        .expect("predict_entities");

    // Reference from crates/gliner-component/tests/fixtures/
    // reference_gliner.json — the four spans the Python `gliner`
    // reference produces on the sentence at REFERENCE_TEXT with
    // the label set REFERENCE_LABELS at threshold 0.5.
    let expected: Vec<(u32, u32, &str)> = vec![
        (0, 10, "person"),
        (19, 28, "organization"),
        (32, 43, "location"),
        (47, 51, "date"),
    ];

    assert_eq!(
        spans.len(),
        expected.len(),
        "expected {} spans; got {}: {spans:#?}",
        expected.len(),
        spans.len()
    );
    let mut sorted = spans.clone();
    sorted.sort_by_key(|s| s.start);
    for (span, (es, ee, el)) in sorted.iter().zip(expected.iter()) {
        assert_eq!(
            (span.start, span.end, span.label.as_str()),
            (*es, *ee, *el),
            "span {span:?} does not match reference ({es}, {ee}, {el})"
        );
        assert!(
            span.score >= REFERENCE_THRESHOLD,
            "span {span:?} score {} below threshold {REFERENCE_THRESHOLD}",
            span.score
        );
    }
}

#[test]
fn predict_without_model_dir_skips_gracefully() {
    // The runner rejects if model_dir is set but doesn't exist;
    // if model_dir isn't set, the guest fails inside inf::load
    // for want of a preopen. Either way it doesn't panic — the
    // predict_entities call returns an Err.
    let wasm_path = workspace_root().join("target/wasm32-wasip1/release/gliner.composed.wasm");
    if !wasm_path.is_file() {
        skip(&format!("{} missing", wasm_path.display()));
        return;
    }
    let runner = Runner::from_file(&wasm_path).expect("Runner::from_file");
    let err = runner
        .predict_entities(REFERENCE_TEXT, REFERENCE_LABELS, None, None)
        .expect_err("predict_entities should reject when no preopen is set");
    let s = format!("{err:#}");
    assert!(!s.is_empty(), "err should carry a message");
}
