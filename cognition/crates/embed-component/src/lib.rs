// embed(): the semantic-component side of Milestone 11's
// nomic-embed-text-v1.5 sentence-embedding workload. Every stage
// tagged "semantic" in the revised M11 pipeline runs in here. The
// tensor-shaped call (single-graph BERT encoder invoke) crosses the
// tegmentum:ai/inference seam unchanged from Inflect + Detect —
// third-workload validation of the M5 seam's workload-agnosticism.
//
// Tokenization crosses a *second* provider seam:
// `hf:tokenizers/tokenizer-interface` (source in ~/git/tokenizers-wasm/).
// The revised M11 plan swapped the inline tokenizers-crate bundle for
// this Layer-2 provider so any future BERT-shaped workload can plug
// the same tokenizer component rather than re-bundling. The
// tokenizer.json config bytes travel across the inference seam via
// `model.metadata("tokenizer.json")`, same seam Inflect uses for
// `config.json` and Detect uses for `labels.json`.
//
// Task prefixes are baked into the pipeline (never surfaced to the
// caller): `search_document: `, `search_query: `, `classification: `,
// `clustering: ` — the four tasks nomic explicitly trained on.
//
// Reference for the numerical pipeline is
// `crates/embed-component/scripts/compute_embed_reference.py` — a plain
// Python `sentence-transformers` implementation of the same recipe
// against the fixed input. That script produces the ground truth this
// component's e2e test tolerances against (cosine >= 0.9999).

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "embedder",
        path: "../../wit",
        generate_all,
    });
}

pub mod pool;

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3) shape mirrored from
// crates/detect-component/src/lib.rs.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::embed::{EmbedError, EmbedTask, Guest};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};
// Retrofit: tokenizer crosses `tegmentum:tokenizer/tokenizer-source`
// (resource-based, cognition-native) instead of the legacy
// `hf:tokenizers/tokenizer-interface` (~/git/tokenizers-wasm). Same
// runtime-bytes ownership stance — the guest still fetches
// tokenizer.json across the metadata seam — just crossing the newer
// WIT. See wit/world.wit `world embedder` for the migration
// rationale.
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

// Milestone 11 (revised) hardcodes the model name — same shortcut
// Inflect took in M5 and Detect took in M10. WasmOS's artifact-service
// story is the natural place for real model selection.
const MODEL_NAME: &str = "nomic-embed-text-v1.5";

// Nomic-embed-text-v1.5 (BERT-family) I/O contract from the ONNX export
// (verified via `onnxruntime.InferenceSession.get_inputs/outputs`):
//   inputs:  input_ids [batch, seq] int64
//            token_type_ids [batch, seq] int64  (all zeros)
//            attention_mask [batch, seq] int64
//   outputs: last_hidden_state [batch, seq, 768] float32
const GRAPH_NAME: &str = "default";
const INPUT_IDS: &str = "input_ids";
const ATTENTION_MASK: &str = "attention_mask";
const TOKEN_TYPE_IDS: &str = "token_type_ids";
const OUTPUT_HIDDEN_STATE: &str = "last_hidden_state";

// Nomic-embed-text-v1.5's declared hidden size.  Kept as a fallback
// for hosts too old to satisfy `host:onnx-runtime` slice 1b's
// `session.output-schemas()`; the live path calls
// `model.schema(GRAPH_NAME)` at load time and reads the last-axis
// `Dim::Fixed(n)` off the `last_hidden_state` output — that's the
// dimension nomic (or any BERT-shaped export loaded under the same
// component name) actually declares.  Only this file's fallback
// path uses the const now; `pool::MATRYOSHKA_DIMS` still hardcodes
// the trained matryoshka rungs (a nomic-specific property, not a
// generic shape).
const EMBED_DIM_FALLBACK: usize = 768;

// Model positional limit. Nomic-embed-text-v1.5 uses a modified BERT
// with Dynamic-NTK RoPE; the ONNX export limits sequence length to
// 8192, but for parity with sentence-transformers we truncate at 512
// (its default max-len for the model). Callers passing longer text
// silently get truncated, same as sentence-transformers.
const MAX_SEQ_LEN: usize = 512;

impl Guest for Component {
    fn embed(
        text: String,
        task: EmbedTask,
        target_dim: Option<u32>,
    ) -> Result<Vec<f32>, EmbedError> {
        embed_impl(&text, task, target_dim)
    }
}

fn task_prefix(task: EmbedTask) -> &'static str {
    match task {
        EmbedTask::Document => "search_document: ",
        EmbedTask::Query => "search_query: ",
        EmbedTask::Classification => "classification: ",
        EmbedTask::Clustering => "clustering: ",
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

    // Validate target-dim up-front so a caller passing an untrained
    // matryoshka dim gets a clear error before we spend a few hundred
    // ms on the encoder.
    if let Some(n) = target_dim {
        if !pool::MATRYOSHKA_DIMS.contains(&n) {
            return Err(EmbedError::InvalidInput(format!(
                "target-dim {n} is not one of nomic's trained matryoshka \
                 dimensions {:?}",
                pool::MATRYOSHKA_DIMS
            )));
        }
    }

    // Stage 1: load the model (via the M5 inference seam) — same
    // load-then-cache semantics Inflect and Detect use.
    let model = inf::load(MODEL_NAME).map_err(|e| {
        EmbedError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;

    // Stage 1b: discover the model's hidden size from its declared
    // output schema — the last-axis `Fixed(n)` on `last_hidden_state`
    // is what BERT-shaped ONNX exports carry.  Falls back to the
    // nomic-v1.5 constant only when the host can't return a schema
    // (older `host:onnx-runtime` without slice 1b, or a Layer-2
    // provider that only publishes a manifest and no ORT
    // introspection).  See slice-3 note in
    // docs/host-onnx-runtime-plan.md.
    let embed_dim = discover_hidden_dim(&model);

    // Stage 2: pull tokenizer.json across the metadata seam and build
    // the tokenizer resource via the hf:tokenizers provider (Layer-2).
    // Same metadata path Inflect uses for config.json / Detect uses
    // for labels.json.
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
    // Nomic-embed-text-v1.5 was fine-tuned on task-prefixed inputs;
    // the prefix must be stitched in front of the user text BEFORE
    // tokenization so the [CLS]/[SEP]-wrapped ids reflect the prefix
    // as regular content tokens (which is what the training saw).
    //
    // The tegmentum:tokenizer/tokenizer-source WIT hardcodes
    // add-special-tokens=true (no per-call flag), matching the old
    // hf:tokenizers call site's `true` argument, so no semantic
    // change here.
    let prefixed = format!("{}{}", task_prefix(task), text);
    let encoding = tokenizer.encode(&prefixed).map_err(|e| {
        EmbedError::InvalidInput(format!(
            "tokenizer.encode failed: {}",
            tokenizer_err_display(&e)
        ))
    })?;

    // Truncate at MAX_SEQ_LEN (post special tokens); sentence-
    // transformers does the same by default.  Nomic's ONNX export
    // is DYNAMIC-shape (unlike e5-small-v2's fixed [1, 128]), so no
    // padding is needed downstream.
    let take = encoding.ids.len().min(MAX_SEQ_LEN);
    if take == 0 {
        return Err(EmbedError::InvalidInput(
            "tokenizer produced zero tokens".into(),
        ));
    }
    let seq_len = take;
    let ids: Vec<u32> = encoding.ids[..take].to_vec();
    // tegmentum:tokenizer models attention_mask + special_mask as
    // `list<bool>` (vs hf:tokenizers' `list<u32>`); convert here so
    // the tensor-building code below stays u32-typed.
    let attention_mask: Vec<u32> = encoding.attention_mask[..take]
        .iter()
        .map(|&b| u32::from(b))
        .collect();
    let type_ids: Vec<u32> = encoding.type_ids[..take].to_vec();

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
    // token_type_ids is required for the nomic ONNX export (three
    // inputs on the graph); some other BERT exports omit it. We
    // conditionally include it based on what the graph declares —
    // same input_names() pattern Inflect uses for the optional
    // `noise_scale_w` input.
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
    // Nomic's `1_Pooling/config.json` sets `pooling_mode_mean_tokens:
    // true` (NOT `pooling_mode_cls_token`) — every nomic-embed variant
    // uses mean-pooling. Verified during M11 model-fetch. This is a
    // deliberate difference from the original M11 BGE pipeline (which
    // used CLS pool per its own config).
    if hidden_shape != vec![1u32, seq_len as u32, embed_dim as u32] {
        return Err(EmbedError::InferenceFailed(format!(
            "unexpected {OUTPUT_HIDDEN_STATE} shape {hidden_shape:?}; \
             expected [1, {seq_len}, {embed_dim}]"
        )));
    }
    let full = pool::mean_pool_normalise(&hidden, &attention_mask, seq_len, embed_dim)
        .map_err(EmbedError::InferenceFailed)?;

    // Stage 6: matryoshka truncation (optional).
    let out = match target_dim {
        None => full,
        Some(n) if n as usize == embed_dim => full,
        Some(n) => pool::matryoshka_truncate(&full, n).map_err(EmbedError::InvalidInput)?,
    };
    Ok(out)
}

/// Read the model's declared hidden size off the `last_hidden_state`
/// output schema.  Returns [`EMBED_DIM_FALLBACK`] on any of:
///
///   - The provider doesn't publish a schema for [`GRAPH_NAME`]
///     (older `host:onnx-runtime`, or a provider whose only
///     schema source is a missing manifest).
///   - The schema declares no output named
///     [`OUTPUT_HIDDEN_STATE`] — a signal the loaded model isn't
///     BERT-shaped in the way this component assumes; the pipeline
///     downstream will surface the mismatch as a shape error.
///   - The `last_hidden_state` shape's last axis is symbolic (batch,
///     "dyn", or any named).  BERT-family exports always declare
///     the hidden axis as concrete — a symbolic hidden dim is
///     surprising enough that falling back to the nomic-v1.5
///     constant is safer than trusting an unrelated axis.
fn discover_hidden_dim(model: &inf::Model) -> usize {
    let Some(schema) = model.schema(GRAPH_NAME.into()) else {
        return EMBED_DIM_FALLBACK;
    };
    let Some(last_hidden) = schema
        .outputs
        .iter()
        .find(|s| s.name == OUTPUT_HIDDEN_STATE)
    else {
        return EMBED_DIM_FALLBACK;
    };
    match last_hidden.shape.last() {
        Some(Dim::Fixed(n)) => *n as usize,
        _ => EMBED_DIM_FALLBACK,
    }
}

/// Find a named-tensor by name, extract its f32 payload plus shape.
/// Identical shape to `detect-component/src/lib.rs::take_f32_by_name`.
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

// The wit-bindgen `export!` macro emits `#[export_name = "..."]` stubs
// that the ABI depends on. On `wasm32-*` those live inside the built
// component; on native they force a cdylib link with undefined refs
// because rustc emits `-u <symbol>` for each declared export but the
// stubs sit inside a `const _: () = { ... }` scope that the native
// linker doesn't retain (macOS ld64 reports them as `<initial-undefines>`).
// The cdylib exists only so `cargo component build` has a target on
// `wasm32-wasip1`; it is not consumed on native. Gating the macro on
// `target_arch = "wasm32"` keeps the wasm output byte-identical while
// letting the native cdylib link cleanly. Fixed workspace-wide; see
// crates/{inflect,detect,phonemizer-provider-piper}-*/src/lib.rs for
// the matching gates.
#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);
