// embed-e5: the semantic-component side of Milestone 12's
// intfloat/e5-small-v2 sentence-embedding workload — a second
// implementation of the M11 `tegmentum:ai/embed` seam. Everything the
// M11 nomic component does structurally, this component does too;
// only the model, dim, task-prefix vocabulary, and the reject-at-
// boundary rules for unsupported task/dim differ. The M11 pipeline is
// the reference; see crates/embed-component/src/lib.rs for the
// annotated original.
//
// The whole point of this crate is to hold the WIT surface still
// (`wit/embed.wit` unchanged, `world embedder-e5` mirrors
// `world embedder`) while validating that a workload whose trained
// vocabulary differs from nomic's — different task prefixes, no
// matryoshka — still fits behind the same seam via reject-at-boundary
// answers to `Classification`/`Clustering`/non-384 `target-dim`. See
// docs/milestone-12-plan.md §3.
//
// Every mechanism from M11 is unchanged: tokenization crosses the
// `hf:tokenizers/tokenizer-interface` provider seam; tensor I/O
// crosses `tegmentum:ai/inference`; the tokenizer.json bytes travel
// via `model.metadata("tokenizer.json")`.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "embedder-e5",
        path: "../../wit",
        generate_all,
    });
}

pub mod pool;

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3) shape mirrored from
// crates/embed-component/src/lib.rs.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::embed::{EmbedError, EmbedTask, Guest};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
// Milestone-12+ retrofit: the tokenizer crossed a new WIT boundary.
// Was `hf:tokenizers/tokenizer-interface` (resource-based, from
// ~/git/tokenizers-wasm); now `tegmentum:tokenizer/tokenizer-source`
// (same resource shape, satisfied by stringcheese-tokenizer-
// component-hf-source at compose time). Same runtime-bytes
// ownership stance — the guest still fetches tokenizer.json across
// the metadata seam and hands the provider a UTF-8 blob at load —
// just crossing the newer WIT instead.
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

// Milestone 12 hardcodes the model name — same shortcut Inflect took
// in M5, Detect took in M10, and Embed (nomic) took in M11. WasmOS's
// artifact-service story is the natural place for real model
// selection.
const MODEL_NAME: &str = "e5-small-v2";

// E5-small-v2 (BERT-family) I/O contract from the ONNX export
// (verified via `onnxruntime.InferenceSession.get_inputs/outputs`):
//   inputs:  input_ids [batch, seq] int64
//            attention_mask [batch, seq] int64
//            token_type_ids [batch, seq] int64  (all zeros)
//   outputs: last_hidden_state [batch, seq, 384] float32
// Same three-input BERT shape as nomic-embed-text-v1.5.
const GRAPH_NAME: &str = "default";
const INPUT_IDS: &str = "input_ids";
const ATTENTION_MASK: &str = "attention_mask";
const TOKEN_TYPE_IDS: &str = "token_type_ids";
const OUTPUT_HIDDEN_STATE: &str = "last_hidden_state";

// E5-small-v2 hidden size. Fixed — no matryoshka truncation is
// supported (see `validate_target_dim` for the reject-at-boundary
// rule).
const EMBED_DIM: usize = 384;

// The ONNX export ships with a FIXED input shape of [1, 128] for
// input_ids / attention_mask / token_type_ids — ORT rejects any
// other second-dimension size at run time. The Rust guest truncates
// LONGER inputs to 128 and pads SHORTER inputs with pad_id=0 +
// attention_mask=0 up to 128 so the tensor shape matches the graph.
// (E5-small-v2's underlying model supports up to 512 positional
// embeddings; a re-export with dynamic sequence dim would let this
// constant grow — but the shipped cognition-models/e5-small-v2
// export is 128-fixed.)
const MAX_SEQ_LEN: usize = 128;

/// Padding id for the E5-small-v2 tokenizer. `[PAD]` is id 0 in
/// every BERT-family export I checked; a real regression here would
/// surface as a nonsense embedding rather than a shape mismatch,
/// so the constant is documented alongside the shape reason above.
const PAD_ID: u32 = 0;

impl Guest for Component {
    fn embed(
        text: String,
        task: EmbedTask,
        target_dim: Option<u32>,
    ) -> Result<Vec<f32>, EmbedError> {
        embed_impl(&text, task, target_dim)
    }
}

/// Map an `EmbedTask` variant to the e5 task prefix string, or return
/// an `Unsupported` error for tasks e5 was not trained on.
///
/// E5-small-v2 was trained with a **two-task** prefix vocabulary
/// (`passage: ` and `query: `) — asymmetric retrieval only. The
/// nomic-family's `classification` and `clustering` tasks have no
/// analogue in e5 training; passing them here returns an `Unsupported`
/// error rather than silently mapping to `passage:` (which would
/// return a valid-shaped vector with worse quality than a caller who
/// picked nomic would get). This is the plan §3 discipline: the WIT
/// names the general capability; each implementation documents its
/// subset.
fn task_prefix(task: EmbedTask) -> Result<&'static str, EmbedError> {
    match task {
        EmbedTask::Document => Ok("passage: "),
        EmbedTask::Query => Ok("query: "),
        EmbedTask::Classification => Err(EmbedError::Unsupported(
            "e5-small-v2 was not trained on the 'classification' task; \
             use nomic-embed-text-v1.5 (via world embedder) for portable \
             classification embeddings"
                .into(),
        )),
        EmbedTask::Clustering => Err(EmbedError::Unsupported(
            "e5-small-v2 was not trained on the 'clustering' task; \
             use nomic-embed-text-v1.5 (via world embedder) for portable \
             clustering embeddings"
                .into(),
        )),
    }
}

/// Validate the caller-supplied `target-dim` against e5-small-v2's
/// fixed 384-dim output. E5 is NOT a matryoshka-trained representation,
/// so truncation to a smaller dim has no quality guarantee. Callers
/// wanting a matryoshka-friendly embed should pick nomic (M11).
fn validate_target_dim(target_dim: Option<u32>) -> Result<(), EmbedError> {
    match target_dim {
        None => Ok(()),
        Some(n) if n as usize == EMBED_DIM => Ok(()),
        Some(n) => Err(EmbedError::InvalidInput(format!(
            "e5-small-v2 dim is fixed at {EMBED_DIM}; matryoshka \
             truncation not supported (requested {n}). Use \
             nomic-embed-text-v1.5 for matryoshka-truncatable \
             embeddings."
        ))),
    }
}

fn embed_impl(
    text: &str,
    task: EmbedTask,
    target_dim: Option<u32>,
) -> Result<Vec<f32>, EmbedError> {
    if text.is_empty() {
        return Err(EmbedError::InvalidInput("input text is empty".into()));
    }

    // Fail fast at the boundary — before any inference cost — for the
    // two reject-at-boundary cases the plan §3 called out.
    let prefix = task_prefix(task)?;
    validate_target_dim(target_dim)?;

    // Stage 1: load the model (via the M5 inference seam).
    let model = inf::load(MODEL_NAME).map_err(|e| {
        EmbedError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;

    // Stage 2: pull tokenizer.json across the metadata seam and build
    // the tokenizer resource via the hf:tokenizers provider (Layer-2).
    let tokenizer_bytes = model.metadata("tokenizer.json").ok_or_else(|| {
        EmbedError::InferenceFailed(
            "model metadata 'tokenizer.json' missing; expected the HuggingFace \
             tokenizer.json alongside the model"
                .into(),
        )
    })?;
    let tokenizer_json = std::str::from_utf8(&tokenizer_bytes).map_err(|e| {
        EmbedError::InferenceFailed(format!("tokenizer.json is not UTF-8: {e}"))
    })?;
    let tokenizer = TokenizerHandle::from_json(&tokenizer_json.to_string())
        .map_err(|e| {
            EmbedError::InferenceFailed(format!(
                "tokenizer-source::from-json failed: {}",
                tokenizer_err_display(&e)
            ))
        })?;

    // Stage 3: prepend the task prefix and encode.
    //
    // E5-small-v2 was fine-tuned on task-prefixed inputs; the prefix
    // must be stitched in front of the user text BEFORE tokenization
    // so the [CLS]/[SEP]-wrapped ids reflect the prefix as regular
    // content tokens.
    //
    // The tegmentum:tokenizer/tokenizer-source WIT hardcodes
    // add-special-tokens=true (no per-call flag) — matches the old
    // hf:tokenizers call site's `true` argument, so no semantic
    // change here.
    let prefixed = format!("{}{}", prefix, text);
    let encoding = tokenizer.encode(&prefixed).map_err(|e| {
        EmbedError::InvalidInput(format!(
            "tokenizer.encode failed: {}",
            tokenizer_err_display(&e)
        ))
    })?;

    // Truncate at MAX_SEQ_LEN (post special tokens); sentence-
    // transformers does the same by default. The ONNX export is
    // fixed-shape [1, MAX_SEQ_LEN], so pad shorter sequences with
    // PAD_ID + attention_mask=0.
    let take = encoding.ids.len().min(MAX_SEQ_LEN);
    if take == 0 {
        return Err(EmbedError::InvalidInput(
            "tokenizer produced zero tokens".into(),
        ));
    }
    let mut ids: Vec<u32> = encoding.ids[..take].to_vec();
    // tegmentum:tokenizer models attention_mask + special_mask as
    // `list<bool>` (vs hf:tokenizers' `list<u32>`); convert here so
    // the tensor-building code below stays u32-typed.
    let mut attention_mask: Vec<u32> = encoding.attention_mask[..take]
        .iter()
        .map(|&b| u32::from(b))
        .collect();
    let mut type_ids: Vec<u32> = encoding.type_ids[..take].to_vec();
    if ids.len() < MAX_SEQ_LEN {
        let pad = MAX_SEQ_LEN - ids.len();
        ids.extend(core::iter::repeat_n(PAD_ID, pad));
        attention_mask.extend(core::iter::repeat_n(0u32, pad));
        type_ids.extend(core::iter::repeat_n(0u32, pad));
    }
    let seq_len = MAX_SEQ_LEN;

    // Stage 4: build int64 tensors (ONNX BERT convention) and invoke.
    let shape = vec![1u32, seq_len as u32];
    let mut inputs = vec![
        NamedTensor {
            name: INPUT_IDS.into(),
            value: Tensor {
                shape: shape.clone(),
                data: TensorData::Int64(ids.iter().map(|&x| x as i64).collect()),
            },
        },
        NamedTensor {
            name: ATTENTION_MASK.into(),
            value: Tensor {
                shape: shape.clone(),
                data: TensorData::Int64(
                    attention_mask.iter().map(|&x| x as i64).collect(),
                ),
            },
        },
    ];
    // token_type_ids is required for the e5 ONNX export (three inputs
    // on the graph); conditionally include it based on what the graph
    // declares — same input_names() pattern nomic uses.
    let declared = model.input_names(GRAPH_NAME);
    if declared.iter().any(|n| n == TOKEN_TYPE_IDS) {
        inputs.push(NamedTensor {
            name: TOKEN_TYPE_IDS.into(),
            value: Tensor {
                shape: shape.clone(),
                data: TensorData::Int64(type_ids.iter().map(|&x| x as i64).collect()),
            },
        });
    }

    let outputs = inf::invoke(&model, GRAPH_NAME, &inputs).map_err(|e| {
        EmbedError::InferenceFailed(format!(
            "invoke('{GRAPH_NAME}') failed: {}",
            err_display(&e)
        ))
    })?;

    let (hidden, hidden_shape) = take_f32_by_name(&outputs, OUTPUT_HIDDEN_STATE)?;

    // Stage 5: mean-pool with attention mask, then L2-normalise.
    //
    // E5-small-v2's `1_Pooling/config.json` sets
    // `pooling_mode_mean_tokens: true` — same recipe as nomic. Verified
    // during M12 model-fetch.
    if hidden_shape != vec![1u32, seq_len as u32, EMBED_DIM as u32] {
        return Err(EmbedError::InferenceFailed(format!(
            "unexpected {OUTPUT_HIDDEN_STATE} shape {hidden_shape:?}; \
             expected [1, {seq_len}, {EMBED_DIM}]"
        )));
    }
    let out = pool::mean_pool_normalise(&hidden, &attention_mask, seq_len, EMBED_DIM)
        .map_err(EmbedError::InferenceFailed)?;

    // No matryoshka stage: target_dim was validated up-front, and the
    // only accepted `Some(n)` value is n == EMBED_DIM (a no-op).
    Ok(out)
}

/// Find a named-tensor by name, extract its f32 payload plus shape.
/// Identical shape to `embed-component/src/lib.rs::take_f32_by_name`.
fn take_f32_by_name(
    outputs: &[NamedTensor],
    name: &str,
) -> Result<(Vec<f32>, Vec<u32>), EmbedError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .ok_or_else(|| {
            EmbedError::InferenceFailed(format!("missing output tensor: {name}"))
        })?;
    match &nt.value.data {
        TensorData::Float32(v) => Ok((v.clone(), nt.value.shape.clone())),
        other => Err(EmbedError::InferenceFailed(format!(
            "output '{name}' has wrong dtype: {:?}",
            std::mem::discriminant(other)
        ))),
    }
}

fn err_display(e: &InferenceError) -> String {
    match e {
        InferenceError::ModelNotFound(s) => format!("model-not-found: {s}"),
        InferenceError::UnknownGraph(s) => format!("unknown-graph: {s}"),
        InferenceError::InvalidInput(s) => format!("invalid-input: {s}"),
        InferenceError::ExecutionFailed(s) => format!("execution-failed: {s}"),
        InferenceError::Unsupported(s) => format!("unsupported: {s}"),
    }
}

fn tokenizer_err_display(
    e: &bindings::tegmentum::tokenizer::tokenizer_source::TokenizerError,
) -> String {
    use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerError as TE;
    match e {
        TE::InvalidUtf8 => "invalid-utf8".into(),
        TE::UnknownToken(s) => format!("unknown-token: {s}"),
        TE::DisallowedSpecialToken(s) => format!("disallowed-special-token: {s}"),
        TE::VocabularyMismatch => "vocabulary-mismatch".into(),
        TE::Other(s) => format!("other: {s}"),
    }
}

// See crates/embed-component/src/lib.rs for why this macro is gated on
// wasm32: the wit-bindgen `export!` macro emits `#[export_name = "..."]`
// stubs that force undefined references at native cdylib link time.
#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    // Plan §6 sub-task 12.4 — 3 tests for prefix mapping (including
    // the two `Unsupported` cases) + 2 for target-dim validation.

    #[test]
    fn document_and_query_map_to_e5_prefixes() {
        assert_eq!(task_prefix(EmbedTask::Document).unwrap(), "passage: ");
        assert_eq!(task_prefix(EmbedTask::Query).unwrap(), "query: ");
    }

    #[test]
    fn classification_is_unsupported() {
        match task_prefix(EmbedTask::Classification) {
            Err(EmbedError::Unsupported(msg)) => {
                assert!(
                    msg.contains("classification"),
                    "expected Unsupported to mention 'classification', got: {msg}"
                );
            }
            other => panic!("expected Err(Unsupported), got {other:?}"),
        }
    }

    #[test]
    fn clustering_is_unsupported() {
        match task_prefix(EmbedTask::Clustering) {
            Err(EmbedError::Unsupported(msg)) => {
                assert!(
                    msg.contains("clustering"),
                    "expected Unsupported to mention 'clustering', got: {msg}"
                );
            }
            other => panic!("expected Err(Unsupported), got {other:?}"),
        }
    }

    #[test]
    fn target_dim_none_and_384_are_accepted() {
        assert!(validate_target_dim(None).is_ok());
        assert!(validate_target_dim(Some(384)).is_ok());
    }

    #[test]
    fn target_dim_non_384_returns_invalid_input() {
        for bad in [64u32, 128, 256, 383, 385, 512, 768] {
            match validate_target_dim(Some(bad)) {
                Err(EmbedError::InvalidInput(msg)) => {
                    assert!(
                        msg.contains(&bad.to_string()),
                        "expected InvalidInput to mention {bad}, got: {msg}"
                    );
                }
                other => panic!("expected Err(InvalidInput) for {bad}, got {other:?}"),
            }
        }
    }
}
