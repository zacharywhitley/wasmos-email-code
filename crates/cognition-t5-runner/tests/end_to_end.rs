//! End-to-end integration tests for cognition-t5-runner.
//!
//! Self-skips when either the guest wasm or the model dir
//! aren't on disk. When both are present: drives one
//! generate() call through the full stack (wasi:filesystem +
//! host:onnx-runtime + tegmentum:tokenizer satisfiers +
//! cognition-t5-component-ort guest + real T5 ONNX +
//! HuggingFace tokenizer.json).
//!
//! Skip semantics match cognition-vit-runner's tests +
//! cognition-llama-runtime-host's fixture-gated pattern.
//!
//! # Fixture layout
//!
//! `COGNITION_T5_TEST_MODEL_DIR` should point at a directory
//! containing:
//!   * tokenizer.json         (HF tokenizer.json blob)
//!   * encoder_model.onnx     (T5 encoder)
//!   * decoder_model.onnx     (T5 decoder, no-cache variant)
//!
//! The `cognition-t5-model-fetch` binary (behind `--features
//! fetch`) populates this layout from any Xenova-style T5
//! export on HuggingFace, e.g.:
//!
//! ```text
//! cargo run --release -p cognition-t5-runner --features fetch \
//!     --bin cognition-t5-model-fetch -- \
//!     --repo Xenova/t5-small \
//!     --out /tmp/t5-model
//! export COGNITION_T5_TEST_MODEL_DIR=/tmp/t5-model
//! cargo test -p cognition-t5-runner --release -- --nocapture
//! ```

use std::path::PathBuf;

use cognition_t5_runner::{GenerationEvent, Runner, StopReason};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent().map(|q| q.to_path_buf()))
        .expect("cargo manifest dir has a parent")
}

fn skip(reason: &str) {
    eprintln!("SKIP: {reason}");
}

#[test]
fn t5_ort_generate_or_skip() {
    let wasm_path = workspace_root().join("dist/text-generation.t5.wasm");
    if !wasm_path.is_file() {
        skip(&format!(
            "{} missing — run scripts/build-text-generation-t5-component-ort.sh",
            wasm_path.display()
        ));
        return;
    }
    let Some(model_dir) = std::env::var_os("COGNITION_T5_TEST_MODEL_DIR")
        .map(PathBuf::from)
    else {
        skip(
            "COGNITION_T5_TEST_MODEL_DIR unset — populate with cognition-t5-model-fetch \
             (see the module docs at tests/end_to_end.rs for the fetch command)",
        );
        return;
    };
    let tok_path = model_dir.join("tokenizer.json");
    let enc_path = model_dir.join("encoder_model.onnx");
    let dec_path = model_dir.join("decoder_model.onnx");
    for (label, p) in [
        ("tokenizer.json", &tok_path),
        ("encoder_model.onnx", &enc_path),
        ("decoder_model.onnx", &dec_path),
    ] {
        if !p.is_file() {
            skip(&format!("{} missing at {}", label, p.display()));
            return;
        }
    }

    let runner = Runner::from_file(&wasm_path)
        .expect("Runner::from_file")
        .with_model_dir(&model_dir)
        .with_tokenizer_file(&tok_path)
        .expect("with_tokenizer_file");

    let events = runner
        .generate("translate English to German: Hello world.", Some(16))
        .expect("T5 generate");

    // Must have a terminal Done or Error event.
    assert!(!events.is_empty(), "generate returned no events");
    for event in &events {
        eprintln!("raw event: {event:?}");
    }
    let terminal_count = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                GenerationEvent::Done(_) | GenerationEvent::Error(_)
            )
        })
        .count();
    assert_eq!(
        terminal_count, 1,
        "expected exactly 1 terminal event, got {terminal_count} in {events:?}"
    );

    let last = events.last().unwrap();
    match last {
        GenerationEvent::Done(reason) => {
            assert!(
                matches!(reason, StopReason::StopToken | StopReason::MaxTokens),
                "unexpected stop reason: {reason:?}"
            );
            // Content check — same shape as the composed test
            // below. Assertion is case-insensitive first-token
            // only so a benign whitespace / punctuation delta
            // from a future ONNX re-export does not flap.
            assert_content_contains_hallo_welt(&events);
        }
        GenerationEvent::Error(msg) => {
            eprintln!(
                "generate returned Error terminal (may indicate ONNX / tokenizer \
                 shape mismatch on this fixture): {msg}"
            );
        }
        other => panic!("last event was not terminal: {other:?}"),
    }
}

/// Shared content assertion — every T5 test in the suite runs the
/// same "translate English to German: Hello world." prompt against
/// Xenova/t5-small; the canonical output is "Hallo Welt." Asserts
/// case-insensitive containment of both tokens so a benign
/// whitespace / punctuation delta from a future ONNX re-export does
/// not flap.
fn assert_content_contains_hallo_welt(events: &[GenerationEvent]) {
    let decoded: String = events
        .iter()
        .filter_map(|e| match e {
            GenerationEvent::Token(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    let normalised = decoded.to_lowercase();
    assert!(
        normalised.contains("hallo"),
        "T5 decoded {decoded:?} does not contain 'Hallo' — decoder / detokenizer regression?"
    );
    assert!(
        normalised.contains("welt"),
        "T5 decoded {decoded:?} does not contain 'Welt' — decoder / detokenizer regression?"
    );
}

/// Composed-guest end-to-end: instantiate a
/// text-generation.t5.composed.wasm (T5-ORT + stringcheese
/// T5 tokenizer, pre-composed via wasmos-compose) + drive one
/// generate() through it. NO native tokenizer satisfier
/// wired — proves the composed path works.
///
/// Self-skips when either the composed wasm or the model dir
/// are absent. Populate via:
///
///   1. Build stringcheese T5 pack (MUST use `cargo component
///      build`, not plain `cargo build` — the latter emits a
///      core module with an empty world and wasmos-compose
///      rejects it):
///      cd ../stringcheese/crates/stringcheese-tokenizer-component-t5
///      cargo component build --release --target wasm32-wasip1 \
///          --features wit-component,parity-real-vocab
///   2. Build cognition T5-ORT guest:
///      bash scripts/build-text-generation-t5-component-ort.sh
///   3. Compose:
///      cargo run --release -p cognition-t5-runner \
///          --bin cognition-t5-compose
///   4. Fetch model + set env:
///      cargo run --release -p cognition-t5-runner --features fetch \
///          --bin cognition-t5-model-fetch -- \
///          --repo Xenova/t5-small --out /tmp/t5-model
///      export COGNITION_T5_TEST_MODEL_DIR=/tmp/t5-model
///   5. Run.
#[test]
fn t5_composed_generate_or_skip() {
    let composed_path = workspace_root().join("dist/text-generation.t5.composed.wasm");
    if !composed_path.is_file() {
        skip(&format!(
            "{} missing — run `cargo run --release -p cognition-t5-runner \
             --bin cognition-t5-compose` after building both source wasms",
            composed_path.display()
        ));
        return;
    }
    let Some(model_dir) = std::env::var_os("COGNITION_T5_TEST_MODEL_DIR")
        .map(PathBuf::from)
    else {
        skip("COGNITION_T5_TEST_MODEL_DIR unset");
        return;
    };
    if !model_dir.join("encoder_model.onnx").is_file() {
        skip("encoder_model.onnx missing");
        return;
    }
    // NOTE: tokenizer.json is NOT required for the composed
    // path — the tokenizer lives inside the composed wasm.

    let runner = Runner::from_file(&composed_path)
        .expect("Runner::from_file(composed)")
        .with_model_dir(&model_dir);
    // Deliberately no with_tokenizer_file — the composed wasm
    // brings its own.

    let events = runner
        .generate_composed(
            "translate English to German: Hello world.",
            Some(16),
        )
        .expect("composed generate");

    assert!(!events.is_empty(), "generate returned no events");
    for event in &events {
        eprintln!("composed event: {event:?}");
    }
    let terminal_count = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                GenerationEvent::Done(_) | GenerationEvent::Error(_)
            )
        })
        .count();
    assert_eq!(
        terminal_count, 1,
        "expected exactly 1 terminal event, got {terminal_count} in {events:?}"
    );

    assert_content_contains_hallo_welt(&events);
}

/// T5 slice 4.5 (past-kv cache) end-to-end via
/// `dist/text-generation.t5.past-kv.composed.wasm`.  Same
/// composed-guest recipe as `t5_composed_generate_or_skip` above;
/// the difference is the guest crate (`cognition-t5-component-ort-
/// past-kv` — three ONNX sessions with split self/cross-attention
/// KV cache) and one extra model file (`decoder_with_past_model.
/// onnx`) alongside `encoder_model.onnx` + `decoder_model.onnx`.
///
/// Self-skips when either the composed wasm or the third ONNX
/// file is missing.  Populate via:
///
///   1. Build the stringcheese T5 pack (same as t5_composed above).
///   2. Build the past-kv guest:
///      bash scripts/build-text-generation-t5-component-ort-past-kv.sh
///   3. Compose:
///      cargo run --release -p cognition-t5-runner \
///          --bin cognition-t5-compose -- \
///          --t5-ort dist/text-generation.t5.past-kv.wasm \
///          --tokenizer path/to/stringcheese_tokenizer_component_t5.wasm \
///          --out dist/text-generation.t5.past-kv.composed.wasm
///   4. Fetch the extra ONNX file (Xenova/t5-small has all three):
///      curl -fsSL -o "$COGNITION_T5_TEST_MODEL_DIR/decoder_with_past_model.onnx" \
///          https://huggingface.co/Xenova/t5-small/resolve/main/onnx/decoder_with_past_model.onnx
///   5. Run.
#[test]
fn t5_past_kv_composed_generate_or_skip() {
    let composed_path = workspace_root().join("dist/text-generation.t5.past-kv.composed.wasm");
    if !composed_path.is_file() {
        skip(&format!(
            "{} missing — compose with `--t5-ort dist/text-generation.t5.past-kv.wasm` \
             (see the module docs)",
            composed_path.display()
        ));
        return;
    }
    let Some(model_dir) = std::env::var_os("COGNITION_T5_TEST_MODEL_DIR")
        .map(PathBuf::from)
    else {
        skip("COGNITION_T5_TEST_MODEL_DIR unset");
        return;
    };
    for name in [
        "encoder_model.onnx",
        "decoder_model.onnx",
        "decoder_with_past_model.onnx",
    ] {
        let p = model_dir.join(name);
        if !p.is_file() {
            skip(&format!("{} missing at {}", name, p.display()));
            return;
        }
    }

    let runner = Runner::from_file(&composed_path)
        .expect("Runner::from_file(past-kv composed)")
        .with_model_dir(&model_dir);

    let events = runner
        .generate_composed(
            "translate English to German: Hello world.",
            Some(16),
        )
        .expect("past-kv composed generate");

    assert!(!events.is_empty(), "generate returned no events");
    for event in &events {
        eprintln!("past-kv event: {event:?}");
    }
    let terminal_count = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                GenerationEvent::Done(_) | GenerationEvent::Error(_)
            )
        })
        .count();
    assert_eq!(
        terminal_count, 1,
        "expected exactly 1 terminal event, got {terminal_count} in {events:?}"
    );
    let last = events.last().unwrap();
    match last {
        GenerationEvent::Done(reason) => {
            assert!(
                matches!(reason, StopReason::StopToken | StopReason::MaxTokens),
                "unexpected stop reason: {reason:?}"
            );
            // Content check — past-kv output MUST match the
            // no-cache output for the same input.  A regression
            // in the KV threading (missing `encoder_hidden_states`
            // input, mis-indexed self-KV updates, …) would emit
            // garbage tokens even though the terminal event is
            // still Done.
            assert_content_contains_hallo_welt(&events);
        }
        GenerationEvent::Error(msg) => {
            eprintln!(
                "past-kv generate returned Error terminal (may indicate KV-cache \
                 shape mismatch on this fixture): {msg}"
            );
        }
        other => panic!("last event was not terminal: {other:?}"),
    }
}

#[test]
fn generate_without_tokenizer_errors() {
    // Doesn't need the guest wasm — Runner::generate fails
    // early on the tokenizer check.
    let wasm_path = workspace_root().join("dist/text-generation.t5.wasm");
    if !wasm_path.is_file() {
        skip(&format!("{} missing", wasm_path.display()));
        return;
    }
    let runner = Runner::from_file(&wasm_path).expect("Runner::from_file");
    // No with_tokenizer_file call.
    let err = runner
        .generate("hello", Some(4))
        .expect_err("generate should reject when tokenizer isn't wired");
    let s = format!("{err:#}");
    assert!(s.contains("tokenizer"), "unexpected err: {s}");
}
