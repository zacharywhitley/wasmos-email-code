// NLI-based zero-shot text classifier semantic guest.
// Exports `tegmentum:ai/zero-shot-text-classify`.
//
// Pipeline:
//   1. inf::load(MODEL_NAME) + fetch tokenizer.json
//   2. For each candidate label:
//      a. build hypothesis = template.replace("{}", label)
//      b. encode (text, hypothesis) as pair
//      c. forward → 3-way logits (contradiction, neutral, entailment)
//      d. keep entailment logit
//   3. multi-label=false → softmax over per-label entailment logits
//      multi-label=true  → sigmoid(entailment - contradiction) each

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "zero-shot-text-classifier",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::zero_shot_text_classify::{
    ClassifyError, ClassifyOptions, Guest, ScoredLabel,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

const MODEL_NAME: &str = "bart-mnli";
const INPUT_IDS: &str = "input_ids";
const ATTENTION_MASK: &str = "attention_mask";
const OUTPUT_LOGITS: &str = "logits";

// BART-MNLI label order from the HF config:
//   0 = contradiction, 1 = neutral, 2 = entailment
const CONTRADICTION_IDX: usize = 0;
const ENTAILMENT_IDX: usize = 2;

const DEFAULT_HYPOTHESIS_TEMPLATE: &str = "This text is about {}.";
const DEFAULT_MAX_LENGTH: usize = 256;
const PAD_TOKEN_ID: u32 = 1;
const BOS_TOKEN_ID: u32 = 0;
const SEP_TOKEN_ID: u32 = 2;
const EOS_TOKEN_ID: u32 = 2;

impl Guest for Component {
    fn classify(
        text: String,
        labels: Vec<String>,
        options: Option<ClassifyOptions>,
    ) -> Result<Vec<ScoredLabel>, ClassifyError> {
        if labels.is_empty() {
            return Err(ClassifyError::InvalidInput("empty labels".into()));
        }
        let multi_label = options.as_ref().and_then(|o| o.multi_label).unwrap_or(false);
        let hypothesis_template = options
            .as_ref()
            .and_then(|o| o.hypothesis_template.clone())
            .unwrap_or_else(|| DEFAULT_HYPOTHESIS_TEMPLATE.to_string());

        let model = inf::load(MODEL_NAME).map_err(|e| {
            ClassifyError::InferenceFailed(format!("load: {}", err_display(&e)))
        })?;
        let tokenizer_bytes = model.metadata("tokenizer.json").ok_or_else(|| {
            ClassifyError::InferenceFailed("tokenizer.json not found".into())
        })?;
        let tokenizer = TokenizerHandle::from_bytes(&tokenizer_bytes).map_err(|e| {
            ClassifyError::InferenceFailed(format!("tokenizer parse: {e:?}"))
        })?;

        let text_enc = tokenizer.encode(&text).map_err(|e| {
            ClassifyError::InferenceFailed(format!("encode text: {e:?}"))
        })?;
        let text_ids: Vec<u32> = text_enc.ids.into_iter()
            .filter(|&id| id != BOS_TOKEN_ID && id != EOS_TOKEN_ID)
            .collect();

        let mut per_label: Vec<(f32, f32)> = Vec::with_capacity(labels.len()); // (contradiction, entailment)
        for label in &labels {
            let hypothesis = hypothesis_template.replace("{}", label);
            let hyp_enc = tokenizer.encode(&hypothesis).map_err(|e| {
                ClassifyError::InferenceFailed(format!("encode hypothesis: {e:?}"))
            })?;
            let hyp_ids: Vec<u32> = hyp_enc.ids.into_iter()
                .filter(|&id| id != BOS_TOKEN_ID && id != EOS_TOKEN_ID)
                .collect();
            // Pair layout: <s> text </s></s> hypothesis </s>
            let mut ids: Vec<u32> = Vec::new();
            ids.push(BOS_TOKEN_ID);
            ids.extend(&text_ids);
            ids.push(EOS_TOKEN_ID);
            ids.push(SEP_TOKEN_ID);
            ids.extend(&hyp_ids);
            ids.push(EOS_TOKEN_ID);
            if ids.len() > DEFAULT_MAX_LENGTH {
                ids.truncate(DEFAULT_MAX_LENGTH);
                *ids.last_mut().unwrap() = EOS_TOKEN_ID;
            }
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
                ClassifyError::InferenceFailed(format!("invoke: {}", err_display(&e)))
            })?;
            let (logits, logits_shape) = take_f32_output(&outputs, OUTPUT_LOGITS)?;
            if logits.len() < 3 {
                return Err(ClassifyError::InferenceFailed(format!(
                    "expected 3-way logits, got shape {logits_shape:?}"
                )));
            }
            per_label.push((logits[CONTRADICTION_IDX], logits[ENTAILMENT_IDX]));
        }

        let scores: Vec<f32> = if multi_label {
            per_label.iter().map(|(c, e)| sigmoid(e - c)).collect()
        } else {
            let logits: Vec<f32> = per_label.iter().map(|(_, e)| *e).collect();
            softmax(&logits)
        };
        let mut out: Vec<ScoredLabel> = labels
            .into_iter()
            .zip(scores.into_iter())
            .map(|(l, s)| ScoredLabel { label: l, score: s })
            .collect();
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok(out)
    }
}

fn softmax(logits: &[f32]) -> Vec<f32> {
    let max_l = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = logits.iter().map(|v| (v - max_l).exp()).collect();
    let sum: f32 = exps.iter().sum();
    if sum > 0.0 { exps.iter().map(|v| v / sum).collect() } else { vec![0.0; logits.len()] }
}

fn sigmoid(x: f32) -> f32 { 1.0 / (1.0 + (-x).exp()) }

fn take_f32_output(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), ClassifyError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .or_else(|| outputs.iter().find(|o| matches!(o.value.data, TensorData::Float32(_))))
        .ok_or_else(|| ClassifyError::InferenceFailed(format!("output tensor not found: {name}")))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => return Err(ClassifyError::InferenceFailed(format!("non-f32 output: {other:?}"))),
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
