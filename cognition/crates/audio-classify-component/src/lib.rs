// YAMNet audio classification semantic guest (N5).
// Exports `tegmentum:ai/audio-classify`.
//
// Pipeline:
//   1. caller supplies pcm (f32) at sample_rate.  Resample to 16 kHz
//      via linear interpolation if needed.
//   2. forward via inf::invoke — YAMNet owns the patch loop internally.
//   3. YAMNet output shape (N_patches, 521); mean-reduce along patch
//      axis to a single (521,) score vector.
//   4. load label strings from metadata("yamnet_class_map.csv").
//      Fall back to numeric labels if the CSV isn't present.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "audio-classifier",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::audio_classify::{
    AudioClassifyError, ClassifyOptions, Guest, ScoredLabel,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "yamnet";
const TARGET_SR: u32 = 16000;
const INPUT_TENSOR: &str = "waveform";

impl Guest for Component {
    fn classify(
        pcm: Vec<f32>,
        sample_rate: u32,
        options: Option<ClassifyOptions>,
    ) -> Result<Vec<ScoredLabel>, AudioClassifyError> {
        if pcm.is_empty() {
            return Err(AudioClassifyError::InvalidInput("empty pcm".into()));
        }
        if sample_rate == 0 {
            return Err(AudioClassifyError::UnsupportedSampleRate(
                "sample rate must be > 0".into(),
            ));
        }
        let top_k = options.as_ref().and_then(|o| o.top_k).map(|v| v as usize);
        let score_th = options.as_ref().and_then(|o| o.score_threshold).unwrap_or(0.0);

        let resampled = if sample_rate == TARGET_SR {
            pcm
        } else {
            resample_linear(&pcm, sample_rate, TARGET_SR)
        };

        let model = inf::load(MODEL_NAME).map_err(|e| {
            AudioClassifyError::InferenceFailed(format!("load: {}", err_display(&e)))
        })?;
        let n = resampled.len() as u32;
        let input = NamedTensor {
            name: INPUT_TENSOR.into(),
            value: Tensor {
                shape: vec![n],
                data: TensorData::Float32(resampled),
            },
        };
        let outputs = inf::invoke(&model, "default", &[input]).map_err(|e| {
            AudioClassifyError::InferenceFailed(format!("invoke: {}", err_display(&e)))
        })?;
        let (scores, shape) = take_f32(&outputs)?;
        // YAMNet output: either (N_patches, 521) or (521,) depending on export.
        let (patches, classes) = match shape.len() {
            1 => (1, shape[0] as usize),
            2 => (shape[0] as usize, shape[1] as usize),
            _ => return Err(AudioClassifyError::InferenceFailed(format!(
                "unexpected YAMNet output shape {shape:?}"
            ))),
        };
        let mut per_class: Vec<f32> = vec![0.0; classes];
        for p in 0..patches {
            for c in 0..classes {
                per_class[c] += scores[p * classes + c];
            }
        }
        if patches > 0 {
            for v in &mut per_class { *v /= patches as f32; }
        }

        let labels = resolve_labels(&model, classes);
        let mut scored: Vec<ScoredLabel> = per_class
            .into_iter()
            .enumerate()
            .filter(|(_, s)| *s >= score_th)
            .map(|(i, s)| ScoredLabel {
                label: labels.get(i).cloned().unwrap_or_else(|| format!("CLASS_{i}")),
                score: s,
            })
            .collect();
        scored.sort_by(|a, b| b.score.total_cmp(&a.score));
        if let Some(k) = top_k {
            scored.truncate(k);
        }
        Ok(scored)
    }
}

/// Minimal linear resampler.  Not audio-quality, but YAMNet's input
/// has a wide tolerance and the component's job is sample-rate
/// adaptation, not high-fidelity resampling.
fn resample_linear(src: &[f32], src_sr: u32, dst_sr: u32) -> Vec<f32> {
    if src_sr == dst_sr { return src.to_vec(); }
    let ratio = src_sr as f32 / dst_sr as f32;
    let out_len = (src.len() as f32 / ratio) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let x = i as f32 * ratio;
        let x0 = x.floor() as usize;
        let x1 = (x0 + 1).min(src.len() - 1);
        let t = x - x0 as f32;
        let v = src[x0] * (1.0 - t) + src[x1] * t;
        out.push(v);
    }
    out
}

fn resolve_labels(model: &inf::Model, n: usize) -> Vec<String> {
    let Some(bytes) = model.metadata("yamnet_class_map.csv") else {
        return (0..n).map(|i| format!("CLASS_{i}")).collect();
    };
    let Ok(csv) = std::str::from_utf8(&bytes) else {
        return (0..n).map(|i| format!("CLASS_{i}")).collect();
    };
    let mut labels: Vec<String> = Vec::with_capacity(n);
    for (idx, line) in csv.lines().enumerate() {
        if idx == 0 { continue; } // header
        // YAMNet class map: index,mid,display_name
        let parts: Vec<&str> = line.splitn(3, ',').collect();
        if parts.len() >= 3 {
            labels.push(parts[2].trim_matches('"').to_string());
        }
    }
    while labels.len() < n {
        labels.push(format!("CLASS_{}", labels.len()));
    }
    labels
}

fn take_f32(outputs: &[NamedTensor]) -> Result<(Vec<f32>, Vec<u32>), AudioClassifyError> {
    let nt = outputs
        .iter()
        .find(|o| matches!(o.value.data, TensorData::Float32(_)))
        .ok_or_else(|| AudioClassifyError::InferenceFailed("no f32 output".into()))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        _ => unreachable!(),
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
