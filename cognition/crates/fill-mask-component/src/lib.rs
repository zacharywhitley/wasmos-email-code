// Fill-mask / MLM semantic guest (N4).  Exports `tegmentum:ai/fill-mask`.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "fill-masker",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::fill_mask::{Completion, FillMaskError, Guest};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

const MODEL_NAME: &str = "bert-mlm";
const INPUT_IDS: &str = "input_ids";
const ATTENTION_MASK: &str = "attention_mask";
const OUTPUT_LOGITS: &str = "logits";

// BERT uncased: [MASK] = id 103.  RoBERTa: <mask> = id 50264.  The
// component tries both; whichever token appears in the encoded ids
// is the one we pick.
const BERT_MASK_ID: u32 = 103;
const ROBERTA_MASK_ID: u32 = 50264;

const DEFAULT_TOP_K: u32 = 5;

impl Guest for Component {
    fn fill(text: String, top_k: Option<u32>) -> Result<Vec<Completion>, FillMaskError> {
        if text.is_empty() {
            return Err(FillMaskError::InvalidInput("empty text".into()));
        }
        let k = top_k.unwrap_or(DEFAULT_TOP_K) as usize;
        if k == 0 {
            return Err(FillMaskError::InvalidInput("top-k must be > 0".into()));
        }

        let model = inf::load(MODEL_NAME).map_err(|e| {
            FillMaskError::InferenceFailed(format!("load: {}", err_display(&e)))
        })?;
        let tokenizer_bytes = model.metadata("tokenizer.json").ok_or_else(|| {
            FillMaskError::InferenceFailed("tokenizer.json not found".into())
        })?;
        let tokenizer = TokenizerHandle::from_bytes(&tokenizer_bytes).map_err(|e| {
            FillMaskError::InferenceFailed(format!("tokenizer parse: {e:?}"))
        })?;
        let enc = tokenizer.encode(&text).map_err(|e| {
            FillMaskError::InferenceFailed(format!("tokenizer.encode: {e:?}"))
        })?;
        let seq_len = enc.ids.len();
        let mask_pos = enc.ids.iter().position(|&id| id == BERT_MASK_ID || id == ROBERTA_MASK_ID)
            .ok_or_else(|| FillMaskError::InvalidInput(
                "text must contain [MASK] or <mask> marker".into()
            ))?;

        let input_ids: Vec<i64> = enc.ids.iter().map(|v| *v as i64).collect();
        let attn: Vec<i64> = vec![1; seq_len];
        let shape = vec![1, seq_len as u32];
        let inputs = vec![
            NamedTensor {
                name: INPUT_IDS.into(),
                value: Tensor { shape: shape.clone(), data: TensorData::Int64(input_ids) },
            },
            NamedTensor {
                name: ATTENTION_MASK.into(),
                value: Tensor { shape, data: TensorData::Int64(attn) },
            },
        ];
        let outputs = inf::invoke(&model, "default", &inputs).map_err(|e| {
            FillMaskError::InferenceFailed(format!("invoke: {}", err_display(&e)))
        })?;
        let (logits, logits_shape) = take_f32(&outputs, OUTPUT_LOGITS)?;
        // Shape (1, S, V).  Extract the vocab row at mask_pos.
        let vocab = *logits_shape.last().ok_or_else(|| {
            FillMaskError::InferenceFailed("logits shape has no vocab dim".into())
        })? as usize;
        if mask_pos >= seq_len {
            return Err(FillMaskError::InferenceFailed("mask pos out of range".into()));
        }
        let base = mask_pos * vocab;
        let slice = &logits[base..base + vocab];
        let probs = softmax(slice);

        // Top-K: linear scan is fine for k<<vocab.
        let mut idx_probs: Vec<(usize, f32)> = probs.iter().enumerate().map(|(i, p)| (i, *p)).collect();
        idx_probs.sort_by(|a, b| b.1.total_cmp(&a.1));
        idx_probs.truncate(k);

        let mut out = Vec::with_capacity(k);
        for (token_id, score) in idx_probs {
            let token_str = tokenizer
                .decode(&[token_id as u32])
                .unwrap_or_else(|_| String::new())
                .trim()
                .to_string();
            // Rebuild sequence with the mask replaced.
            let mut rebuilt_ids: Vec<u32> = enc.ids.clone();
            rebuilt_ids[mask_pos] = token_id as u32;
            let sequence = tokenizer
                .decode(&rebuilt_ids)
                .unwrap_or_else(|_| String::new());
            out.push(Completion { token: token_str, score, sequence });
        }
        Ok(out)
    }
}

fn softmax(logits: &[f32]) -> Vec<f32> {
    let max_l = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = logits.iter().map(|v| (v - max_l).exp()).collect();
    let sum: f32 = exps.iter().sum();
    if sum > 0.0 { exps.iter().map(|v| v / sum).collect() } else { vec![0.0; logits.len()] }
}

fn take_f32(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), FillMaskError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .or_else(|| outputs.iter().find(|o| matches!(o.value.data, TensorData::Float32(_))))
        .ok_or_else(|| FillMaskError::InferenceFailed(format!("output tensor not found: {name}")))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => return Err(FillMaskError::InferenceFailed(format!("non-f32 output: {other:?}"))),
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
