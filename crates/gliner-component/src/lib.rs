// predict_entities(): the semantic-component side of Milestone 17's
// gliner-multitask-v1.0 zero-shot NER workload. Same three-provider-
// seam shape as the M11 embed workloads — inference + tokenizer +
// (implicit) filesystem via wasi:*.
//
// Wire: text + labels + threshold cross the tegmentum:ai/ner seam;
// tokenizer via tegmentum:tokenizer/tokenizer-source@0.1.0 (post-retrofit
// from the legacy hf:tokenizers/tokenizer-interface — same migration
// embed / embed-e5 landed 2026-09-06); ONNX invoke via
// tegmentum:ai/inference. Same generic seams five workloads share
// (Inflect, Detect, Embed nomic, Embed e5, GLiNER NER).
//
// Pipeline (owns the workload-specific behavior, lives in src/wasm.rs):
//   1. Validate inputs — empty text/labels, threshold in [0.0, 1.0],
//      approximate token budget vs. MAX_SEQ_LEN.
//   2. Load model via inference seam (`inf::load(MODEL_NAME)`).
//   3. Pull tokenizer.json via metadata seam; construct
//      TokenizerHandle::from_json (satisfier-side hf-tokenizers).
//   4. Build GLiNER prompt: "<<ENT>>label1<<ENT>>...<<SEP>>text"
//      (see prompt.rs). The special tokens are declared in the model's
//      added_tokens.json — the tokenizer treats them as single tokens.
//   5. Tokenize; extract input_ids + attention_mask + offsets. The
//      offsets are load-bearing (unlike embed which discards them) —
//      decode.rs needs them to map token spans back to char spans.
//   6. Locate the `<<SEP>>` token's position — the first text-side
//      token starts immediately after it.
//   7. Assemble int64 tensors and invoke over the inference seam.
//   8. Decode the span-logits output (see decode.rs) into typed
//      character spans. Apply the sigmoid + threshold + greedy-NMS
//      post-processing GLiNER's Python `predict_entities` does.
//
// Reference for the numerical pipeline is
// `crates/gliner-component/scripts/compute_gliner_reference.py` — the
// canonical `gliner`-package Python implementation of the same recipe
// against the fixed reference input. That script produces the ground
// truth this component's future e2e tests tolerance against.
//
// ONNX I/O contract — VERIFY AT BUILD TIME. The tensor names in
// wasm.rs are the standard GLiNER export convention; a specific
// `GLiNER.to_onnx()` version may use slightly different names. The
// first successful `cargo component build` + smoke against the real
// model.onnx will surface any mismatch as `InferenceError::InvalidInput`
// from the invoke path — fix by editing the INPUT_* / OUTPUT_*
// constants in wasm.rs. Verify concretely via:
//   python3 -c "import onnxruntime as ort; s = ort.InferenceSession('$GLINER_MODEL_DIR/model.onnx'); \
//     print('in:',  [(i.name, i.shape, i.type) for i in s.get_inputs()]); \
//     print('out:', [(o.name, o.shape, o.type) for o in s.get_outputs()])"

pub mod decode;
pub mod prompt;
pub mod words;

// The wit-bindgen-generated bindings, plus everything that touches them
// (`impl Guest`, ONNX I/O, tokenizer, provider-manifest custom section),
// is wasm32-only. This lets `cargo test -p gliner-component` (native
// target) run the pure-Rust prompt.rs + decode.rs unit tests without
// needing a real bindings.rs from cargo-component.
//
// A native regression harness (mirroring the shape the retired
// crates/embed-component-wasmos-host/ used to carry, and that
// crates/embed-component-wasmos-linked/ carries today) is v1.1
// scaffolding — see the plan doc's "Deferred to v1.1" note.
//
// `bindings` sits at the top level (cargo-component convention writes
// `src/bindings.rs` — do not move) and is wasm32-only; `wasm.rs`
// carries the Guest impl and uses `crate::bindings::...`.
#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "embedder-gliner",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm;
