// Sentiment analysis semantic guest (N2).  Single-pass BERT-family
// classifier; label strings come from the model's config.json's
// id2label mapping.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "sentiment-analyzer",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::sentiment::{
    Guest, ScoredSentiment, SentimentError,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

const MODEL_NAME: &str = "sentiment";
const INPUT_IDS: &str = "input_ids";
const ATTENTION_MASK: &str = "attention_mask";
const OUTPUT_LOGITS: &str = "logits";

// Default labels when config.json is missing.  SST-2 convention:
// 0 = NEGATIVE, 1 = POSITIVE.
const DEFAULT_LABELS: &[&str] = &["NEGATIVE", "POSITIVE"];

impl Guest for Component {
    fn analyze(text: String) -> Result<Vec<ScoredSentiment>, SentimentError> {
        if text.is_empty() {
            return Err(SentimentError::InvalidInput("empty text".into()));
        }
        let model = inf::load(MODEL_NAME).map_err(|e| {
            SentimentError::InferenceFailed(format!("load: {}", err_display(&e)))
        })?;
        let tokenizer_bytes = model.metadata("tokenizer.json").ok_or_else(|| {
            SentimentError::InferenceFailed("tokenizer.json not found".into())
        })?;
        let tokenizer = TokenizerHandle::from_bytes(&tokenizer_bytes).map_err(|e| {
            SentimentError::InferenceFailed(format!("tokenizer parse: {e:?}"))
        })?;
        let enc = tokenizer.encode(&text).map_err(|e| {
            SentimentError::InferenceFailed(format!("tokenizer.encode: {e:?}"))
        })?;
        let seq_len = enc.ids.len();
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
            SentimentError::InferenceFailed(format!("invoke: {}", err_display(&e)))
        })?;
        let (logits, _shape) = take_f32_output(&outputs, OUTPUT_LOGITS)?;
        let probs = softmax(&logits);

        // Resolve id2label from config.json metadata; fall back to default.
        let labels = resolve_labels(&model, probs.len());
        let mut out: Vec<ScoredSentiment> = probs
            .into_iter()
            .enumerate()
            .map(|(i, s)| ScoredSentiment {
                label: labels.get(i).cloned().unwrap_or_else(|| format!("LABEL_{i}")),
                score: s,
            })
            .collect();
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok(out)
    }
}

/// Parse `id2label` from `config.json`.  Keeps the implementation
/// self-contained (no serde): walk the JSON looking for the
/// id2label object and extract the string values.
fn resolve_labels(model: &inf::Model, nclasses: usize) -> Vec<String> {
    let Some(bytes) = model.metadata("config.json") else {
        return DEFAULT_LABELS.iter().take(nclasses).map(|s| s.to_string()).collect();
    };
    let Ok(json) = std::str::from_utf8(&bytes) else {
        return DEFAULT_LABELS.iter().take(nclasses).map(|s| s.to_string()).collect();
    };
    let Some(start) = json.find("\"id2label\"") else {
        return DEFAULT_LABELS.iter().take(nclasses).map(|s| s.to_string()).collect();
    };
    let sub = &json[start..];
    let Some(brace) = sub.find('{') else { return default_labels(nclasses); };
    let Some(close) = sub[brace..].find('}') else { return default_labels(nclasses); };
    let body = &sub[brace + 1..brace + close];
    let mut labels = vec![String::new(); nclasses];
    for part in body.split(',') {
        let mut kv = part.split(':');
        let (Some(k), Some(v)) = (kv.next(), kv.next()) else { continue };
        let key = k.trim().trim_matches('"');
        let val = v.trim().trim_matches('"');
        if let Ok(idx) = key.parse::<usize>() {
            if idx < nclasses {
                labels[idx] = val.to_string();
            }
        }
    }
    // Fill blanks with default.
    for (i, l) in labels.iter_mut().enumerate() {
        if l.is_empty() {
            *l = DEFAULT_LABELS.get(i).map(|s| s.to_string()).unwrap_or_else(|| format!("LABEL_{i}"));
        }
    }
    labels
}

fn default_labels(n: usize) -> Vec<String> {
    (0..n).map(|i| DEFAULT_LABELS.get(i).map(|s| s.to_string()).unwrap_or_else(|| format!("LABEL_{i}"))).collect()
}

fn softmax(logits: &[f32]) -> Vec<f32> {
    let max_l = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = logits.iter().map(|v| (v - max_l).exp()).collect();
    let sum: f32 = exps.iter().sum();
    if sum > 0.0 { exps.iter().map(|v| v / sum).collect() } else { vec![0.0; logits.len()] }
}

fn take_f32_output(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), SentimentError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .or_else(|| outputs.iter().find(|o| matches!(o.value.data, TensorData::Float32(_))))
        .ok_or_else(|| SentimentError::InferenceFailed(format!("output tensor not found: {name}")))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => return Err(SentimentError::InferenceFailed(format!("non-f32 output: {other:?}"))),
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
