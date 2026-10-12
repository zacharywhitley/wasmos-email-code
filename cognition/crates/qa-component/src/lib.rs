// Extractive QA semantic guest (N3).
// Exports `tegmentum:ai/qa`.  Encodes (question, context) with offset
// tracking so the decoded answer span comes straight from the
// original UTF-8 context bytes, not the tokenizer's decode (which
// drops accents / BPE boundaries).

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "qa-answerer",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::qa::{Answer, Guest, QaError};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

const MODEL_NAME: &str = "distilbert-squad";
const INPUT_IDS: &str = "input_ids";
const ATTENTION_MASK: &str = "attention_mask";
const OUTPUT_START: &str = "start_logits";
const OUTPUT_END: &str = "end_logits";

const CLS_TOKEN_ID: u32 = 101;
const SEP_TOKEN_ID: u32 = 102;
const DEFAULT_MAX_LENGTH: usize = 384;

impl Guest for Component {
    fn ask(question: String, context: String) -> Result<Answer, QaError> {
        if question.is_empty() {
            return Err(QaError::InvalidInput("empty question".into()));
        }
        if context.is_empty() {
            return Err(QaError::InvalidInput("empty context".into()));
        }
        let model = inf::load(MODEL_NAME).map_err(|e| {
            QaError::InferenceFailed(format!("load: {}", err_display(&e)))
        })?;
        let tokenizer_bytes = model.metadata("tokenizer.json").ok_or_else(|| {
            QaError::InferenceFailed("tokenizer.json not found".into())
        })?;
        let tokenizer = TokenizerHandle::from_bytes(&tokenizer_bytes).map_err(|e| {
            QaError::InferenceFailed(format!("tokenizer parse: {e:?}"))
        })?;
        let q_enc = tokenizer.encode(&question).map_err(|e| {
            QaError::InferenceFailed(format!("encode question: {e:?}"))
        })?;
        let c_enc = tokenizer.encode(&context).map_err(|e| {
            QaError::InferenceFailed(format!("encode context: {e:?}"))
        })?;
        // Strip the tokenizer's own CLS/SEP wrapping so we can
        // rebuild the pair layout: [CLS] q [SEP] c [SEP].
        let q_ids = trim_specials(&q_enc.ids);
        let c_ids = trim_specials(&c_enc.ids);
        let c_offsets = trim_special_offsets(&c_enc.offsets, &c_enc.ids);

        let overhead = 3;
        let budget = DEFAULT_MAX_LENGTH.saturating_sub(overhead);
        let (q_trunc, c_trunc_len) = if q_ids.len() + c_ids.len() <= budget {
            (q_ids.len(), c_ids.len())
        } else {
            // SQuAD convention: keep full question, truncate context.
            (q_ids.len(), budget.saturating_sub(q_ids.len()))
        };

        let mut ids: Vec<u32> = Vec::with_capacity(DEFAULT_MAX_LENGTH);
        ids.push(CLS_TOKEN_ID);
        ids.extend(&q_ids[..q_trunc]);
        ids.push(SEP_TOKEN_ID);
        let context_start_token = ids.len();
        ids.extend(&c_ids[..c_trunc_len]);
        ids.push(SEP_TOKEN_ID);

        let seq_len = ids.len();
        let input_ids: Vec<i64> = ids.iter().map(|v| *v as i64).collect();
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
            QaError::InferenceFailed(format!("invoke: {}", err_display(&e)))
        })?;
        let (start_logits, _) = take_f32(&outputs, OUTPUT_START)?;
        let (end_logits, _) = take_f32(&outputs, OUTPUT_END)?;

        // Mask question tokens so argmax picks only within the context span.
        let mut best_score = f32::NEG_INFINITY;
        let mut best_start = context_start_token;
        let mut best_end = context_start_token;
        for s in context_start_token..context_start_token + c_trunc_len {
            for e in s..context_start_token + c_trunc_len {
                let score = start_logits[s] + end_logits[e];
                if score > best_score {
                    best_score = score;
                    best_start = s;
                    best_end = e;
                }
            }
        }

        // Map token positions back to byte offsets.  The context's
        // offsets are indexed into the raw context input; adjust for
        // the pair layout.
        let ctx_tok_start = best_start - context_start_token;
        let ctx_tok_end = best_end - context_start_token;
        let (byte_start, byte_end) = if ctx_tok_start < c_offsets.len() && ctx_tok_end < c_offsets.len() {
            (c_offsets[ctx_tok_start].start, c_offsets[ctx_tok_end].end)
        } else {
            (0, 0)
        };
        let span = context
            .as_bytes()
            .get(byte_start as usize..byte_end as usize)
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or("")
            .trim()
            .to_string();
        Ok(Answer {
            text: span,
            score: best_score,
            start: byte_start,
            end: byte_end,
        })
    }
}

fn trim_specials(ids: &[u32]) -> Vec<u32> {
    let mut start = 0;
    let mut end = ids.len();
    if start < end && ids[start] == CLS_TOKEN_ID { start += 1; }
    if end > start && ids[end - 1] == SEP_TOKEN_ID { end -= 1; }
    ids[start..end].to_vec()
}

fn trim_special_offsets(offsets: &[bindings::tegmentum::tokenizer::tokenizer_source::Range], ids: &[u32]) -> Vec<bindings::tegmentum::tokenizer::tokenizer_source::Range> {
    let mut start = 0;
    let mut end = ids.len();
    if start < end && ids[start] == CLS_TOKEN_ID { start += 1; }
    if end > start && ids[end - 1] == SEP_TOKEN_ID { end -= 1; }
    if start < end && end <= offsets.len() {
        offsets[start..end].to_vec()
    } else {
        Vec::new()
    }
}

fn take_f32(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), QaError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .ok_or_else(|| QaError::InferenceFailed(format!("output not found: {name}")))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => return Err(QaError::InferenceFailed(format!("non-f32 output: {other:?}"))),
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
