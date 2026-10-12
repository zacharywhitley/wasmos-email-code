// Cross-encoder reranker semantic guest (new-capabilities S4).
// Exports `tegmentum:ai/rerank` and imports `tegmentum:ai/inference`
// + `tegmentum:tokenizer/tokenizer-source`.
//
// Pipeline:
//   1. inf::load(MODEL_NAME) and fetch tokenizer.json from metadata
//   2. for each (query, doc) in the inputs:
//        encode(query + "[SEP]" + doc) → (ids, type_ids, mask)
//   3. pad all encodings to the batch's max_len (or options.max_length)
//   4. batched forward across the N-pair axis
//   5. read scalar logit per sample from `logits` (shape [N, 1] or [N])
//   6. sort indices by score descending, honor top-k, return

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "reranker",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::rerank::{
    Guest, RerankError, RerankOptions, ScoredDoc,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

const MODEL_NAME: &str = "bge-reranker";
const GRAPH_NAME: &str = "default";
const INPUT_IDS: &str = "input_ids";
const ATTENTION_MASK: &str = "attention_mask";
const TOKEN_TYPE_IDS: &str = "token_type_ids";
const OUTPUT_LOGITS: &str = "logits";

// bge-reranker-base config:
//   max_position_embeddings = 512
//   sep_token_id = 2 (BERT-family)
//   pad_token_id = 0
const DEFAULT_MAX_LENGTH: usize = 512;
const PAD_TOKEN_ID: u32 = 0;
const CLS_TOKEN_ID: u32 = 101;
const SEP_TOKEN_ID: u32 = 102;

impl Guest for Component {
    fn rerank(
        query: String,
        docs: Vec<String>,
        options: Option<RerankOptions>,
    ) -> Result<Vec<ScoredDoc>, RerankError> {
        rerank_impl(&query, &docs, options.as_ref())
    }
}

fn rerank_impl(
    query: &str,
    docs: &[String],
    options: Option<&RerankOptions>,
) -> Result<Vec<ScoredDoc>, RerankError> {
    if docs.is_empty() {
        return Ok(Vec::new());
    }
    let max_length = options
        .and_then(|o| o.max_length)
        .map(|v| v as usize)
        .unwrap_or(DEFAULT_MAX_LENGTH);
    let top_k = options.and_then(|o| o.top_k);

    let model = inf::load(MODEL_NAME).map_err(|e| {
        RerankError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;

    // Fetch tokenizer.json bytes from the inference provider's metadata
    // seam (same pattern embed-component uses).
    let tokenizer_bytes = model.metadata("tokenizer.json").ok_or_else(|| {
        RerankError::InferenceFailed("tokenizer.json not found in model metadata".into())
    })?;
    let tokenizer = TokenizerHandle::from_bytes(&tokenizer_bytes).map_err(|e| {
        RerankError::InferenceFailed(format!("tokenizer parse: {e:?}"))
    })?;

    // Encode each (query, doc) pair as `[CLS] query [SEP] doc [SEP]`.
    // bge-reranker is a BERT-family cross-encoder, so we use the
    // BERT-style pair encoding.  The underlying tokenizer.json already
    // encodes special-token semantics, but we need pair-shaped input
    // and the stringcheese tokenizer-source only exposes single-text
    // encode — so we concatenate with a literal "[SEP]" marker and let
    // the tokenizer pick up the special token's surface form.
    let n_pairs = docs.len();
    let mut encoded_ids: Vec<Vec<u32>> = Vec::with_capacity(n_pairs);
    let mut encoded_type_ids: Vec<Vec<u32>> = Vec::with_capacity(n_pairs);
    let mut actual_lens: Vec<usize> = Vec::with_capacity(n_pairs);
    let mut batch_max_len: usize = 0;

    for doc in docs {
        let q_enc = tokenizer.encode(query).map_err(|e| {
            RerankError::InferenceFailed(format!("tokenizer.encode(query) failed: {e:?}"))
        })?;
        let d_enc = tokenizer.encode(doc).map_err(|e| {
            RerankError::InferenceFailed(format!("tokenizer.encode(doc) failed: {e:?}"))
        })?;
        // Strip leading [CLS] + trailing [SEP] from both encodings;
        // we re-add them explicitly in the pair-shaped layout.
        let q_ids = trim_specials(&q_enc.ids);
        let d_ids = trim_specials(&d_enc.ids);
        // Reserve 3 slots for the special tokens: [CLS] q [SEP] d [SEP].
        let overhead = 3;
        let budget = max_length.saturating_sub(overhead);
        let (q_trunc, d_trunc) = truncate_pair(&q_ids, &d_ids, budget);

        let mut ids: Vec<u32> = Vec::with_capacity(max_length);
        let mut type_ids: Vec<u32> = Vec::with_capacity(max_length);
        ids.push(CLS_TOKEN_ID);
        type_ids.push(0);
        for id in q_trunc {
            ids.push(id);
            type_ids.push(0);
        }
        ids.push(SEP_TOKEN_ID);
        type_ids.push(0);
        for id in d_trunc {
            ids.push(id);
            type_ids.push(1);
        }
        ids.push(SEP_TOKEN_ID);
        type_ids.push(1);

        batch_max_len = batch_max_len.max(ids.len());
        actual_lens.push(ids.len());
        encoded_ids.push(ids);
        encoded_type_ids.push(type_ids);
    }

    // Pad every encoding to batch_max_len.
    let mut flat_ids: Vec<i64> = Vec::with_capacity(n_pairs * batch_max_len);
    let mut flat_type_ids: Vec<i64> = Vec::with_capacity(n_pairs * batch_max_len);
    let mut flat_mask: Vec<i64> = Vec::with_capacity(n_pairs * batch_max_len);
    for i in 0..n_pairs {
        for j in 0..batch_max_len {
            if j < actual_lens[i] {
                flat_ids.push(encoded_ids[i][j] as i64);
                flat_type_ids.push(encoded_type_ids[i][j] as i64);
                flat_mask.push(1);
            } else {
                flat_ids.push(PAD_TOKEN_ID as i64);
                flat_type_ids.push(0);
                flat_mask.push(0);
            }
        }
    }
    let shape = vec![n_pairs as u32, batch_max_len as u32];

    let inputs = vec![
        NamedTensor {
            name: INPUT_IDS.into(),
            value: Tensor { shape: shape.clone(), data: TensorData::Int64(flat_ids) },
        },
        NamedTensor {
            name: ATTENTION_MASK.into(),
            value: Tensor { shape: shape.clone(), data: TensorData::Int64(flat_mask) },
        },
        NamedTensor {
            name: TOKEN_TYPE_IDS.into(),
            value: Tensor { shape, data: TensorData::Int64(flat_type_ids) },
        },
    ];

    let outputs = inf::invoke(&model, GRAPH_NAME, &inputs).map_err(|e| {
        RerankError::InferenceFailed(format!(
            "invoke('{GRAPH_NAME}') failed: {}",
            err_display(&e)
        ))
    })?;
    let (logits, logits_shape) = take_f32_output(&outputs, OUTPUT_LOGITS)?;
    // Expect [N, 1] or [N].  Reduce to [N] scalars.
    let per_pair: Vec<f32> = match logits_shape.len() {
        1 if logits_shape[0] as usize == n_pairs => logits.clone(),
        2 if logits_shape[0] as usize == n_pairs && logits_shape[1] == 1 => logits.clone(),
        2 if logits_shape[0] as usize == n_pairs && logits_shape[1] == 2 => {
            // Binary classifier variant — take the positive-class logit
            // (index 1 by convention).
            (0..n_pairs).map(|i| logits[i * 2 + 1]).collect()
        }
        _ => {
            return Err(RerankError::InferenceFailed(format!(
                "unexpected logits shape {logits_shape:?} for {n_pairs} pairs"
            )))
        }
    };

    let mut scored: Vec<ScoredDoc> = per_pair
        .into_iter()
        .enumerate()
        .map(|(i, score)| ScoredDoc { index: i as u32, score })
        .collect();
    scored.sort_by(|a, b| b.score.total_cmp(&a.score));
    if let Some(k) = top_k {
        scored.truncate(k as usize);
    }
    Ok(scored)
}

fn trim_specials(ids: &[u32]) -> Vec<u32> {
    // Strip exactly one leading CLS and one trailing SEP when
    // present — BERT-family tokenizers always wrap, so we rebuild
    // explicitly for the pair layout.
    let mut start = 0;
    let mut end = ids.len();
    if start < end && ids[start] == CLS_TOKEN_ID {
        start += 1;
    }
    if end > start && ids[end - 1] == SEP_TOKEN_ID {
        end -= 1;
    }
    ids[start..end].to_vec()
}

fn truncate_pair(q: &[u32], d: &[u32], budget: usize) -> (Vec<u32>, Vec<u32>) {
    if q.len() + d.len() <= budget {
        return (q.to_vec(), d.to_vec());
    }
    // bge-reranker's recipe prioritizes the query; truncate the doc.
    let d_budget = budget.saturating_sub(q.len());
    (q.to_vec(), d[..d_budget.min(d.len())].to_vec())
}

fn take_f32_output(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), RerankError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .or_else(|| outputs.iter().find(|o| matches!(o.value.data, TensorData::Float32(_))))
        .ok_or_else(|| RerankError::InferenceFailed(format!("output tensor not found: {name}")))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(RerankError::InferenceFailed(format!(
                "output {name} has non-f32 data: {other:?}"
            )))
        }
    };
    Ok((data, nt.value.shape.clone()))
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

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
