// OWLv2 zero-shot detection semantic guest (T2).
// Exports `tegmentum:ai/zero-shot-detect`.
//
// Pipeline:
//   1. decode + preprocess image → 960×960 CLIP-normalized CHW
//   2. tokenize each candidate label via the model's text tokenizer
//   3. forward (image, label-token-ids) → (per-anchor-boxes, per-anchor-scores)
//   4. threshold + NMS per label
//   5. concatenate across labels, convert box coords back to source

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "zero-shot-detector",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::zero_shot_detect::{
    DetectError, DetectOptions, Guest, Image, ImageFormat, ScoredBox,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

const MODEL_NAME: &str = "owlv2";
const INPUT_SIZE: u32 = 960;
const DEFAULT_SCORE: f32 = 0.1;
const DEFAULT_NMS: f32 = 0.3;
const OWL_SEQ_LEN: usize = 16;

// CLIP ImageNet-ish normalisation (OWLv2 uses CLIP's statistics).
const MEAN_R: f32 = 0.48145466;
const MEAN_G: f32 = 0.4578275;
const MEAN_B: f32 = 0.40821073;
const STD_R: f32 = 0.26862954;
const STD_G: f32 = 0.26130258;
const STD_B: f32 = 0.27577711;

impl Guest for Component {
    fn detect(
        input: Image,
        labels: Vec<String>,
        options: Option<DetectOptions>,
    ) -> Result<Vec<ScoredBox>, DetectError> {
        detect_impl(&input, &labels, options.as_ref())
    }
}

fn detect_impl(
    input: &Image,
    labels: &[String],
    options: Option<&DetectOptions>,
) -> Result<Vec<ScoredBox>, DetectError> {
    if input.data.is_empty() {
        return Err(DetectError::InvalidInput("image bytes empty".into()));
    }
    if labels.is_empty() {
        return Err(DetectError::InvalidInput("empty labels".into()));
    }
    let score_th = options.and_then(|o| o.score_threshold).unwrap_or(DEFAULT_SCORE);
    let nms_th = options.and_then(|o| o.nms_threshold).unwrap_or(DEFAULT_NMS);

    let decoded = decode_rgb(&input.data, input.format)?;
    let (resized, _, _) =
        resize_bilinear_u8(&decoded.rgb, decoded.width, decoded.height, INPUT_SIZE, INPUT_SIZE);
    let chw = normalise_clip_chw(&resized, INPUT_SIZE, INPUT_SIZE);

    let model = inf::load(MODEL_NAME).map_err(|e| {
        DetectError::InferenceFailed(format!("load: {}", err_display(&e)))
    })?;
    let tokenizer_bytes = model.metadata("tokenizer.json").ok_or_else(|| {
        DetectError::InferenceFailed("tokenizer.json not found".into())
    })?;
    let tokenizer = TokenizerHandle::from_bytes(&tokenizer_bytes).map_err(|e| {
        DetectError::InferenceFailed(format!("tokenizer parse: {e:?}"))
    })?;

    // Encode all labels into a single padded (N, seq_len) matrix.
    let n_labels = labels.len();
    let mut ids_flat: Vec<i64> = Vec::with_capacity(n_labels * OWL_SEQ_LEN);
    let mut mask_flat: Vec<i64> = Vec::with_capacity(n_labels * OWL_SEQ_LEN);
    for label in labels {
        let enc = tokenizer.encode(label).map_err(|e| {
            DetectError::InferenceFailed(format!("tokenizer.encode: {e:?}"))
        })?;
        for i in 0..OWL_SEQ_LEN {
            if i < enc.ids.len() {
                ids_flat.push(enc.ids[i] as i64);
                mask_flat.push(1);
            } else {
                ids_flat.push(0);
                mask_flat.push(0);
            }
        }
    }

    let image_input = NamedTensor {
        name: "pixel_values".into(),
        value: Tensor {
            shape: vec![1, 3, INPUT_SIZE, INPUT_SIZE],
            data: TensorData::Float32(chw),
        },
    };
    let text_ids = NamedTensor {
        name: "input_ids".into(),
        value: Tensor {
            shape: vec![n_labels as u32, OWL_SEQ_LEN as u32],
            data: TensorData::Int64(ids_flat),
        },
    };
    let text_mask = NamedTensor {
        name: "attention_mask".into(),
        value: Tensor {
            shape: vec![n_labels as u32, OWL_SEQ_LEN as u32],
            data: TensorData::Int64(mask_flat),
        },
    };
    let outputs = inf::invoke(&model, "default", &[image_input, text_ids, text_mask]).map_err(|e| {
        DetectError::InferenceFailed(format!("invoke: {}", err_display(&e)))
    })?;

    // Expected outputs: `logits` (1, Nboxes, Nlabels) and
    // `pred_boxes` (1, Nboxes, 4).  Shape may differ by model variant;
    // auto-detect via rank.
    let logits = take_named_f32(&outputs, "logits")?;
    let boxes = take_named_f32(&outputs, "pred_boxes")?;
    let n_boxes = boxes.1[1] as usize;

    let mut candidates: Vec<ScoredBox> = Vec::new();
    for b in 0..n_boxes {
        // boxes[1, b, 4] = (cx, cy, w, h), normalized [0, 1].
        let base = b * 4;
        let cx = boxes.0[base];
        let cy = boxes.0[base + 1];
        let w = boxes.0[base + 2];
        let h = boxes.0[base + 3];
        let x0 = (cx - w / 2.0) * decoded.width as f32;
        let y0 = (cy - h / 2.0) * decoded.height as f32;
        let x1 = (cx + w / 2.0) * decoded.width as f32;
        let y1 = (cy + h / 2.0) * decoded.height as f32;
        for (li, label) in labels.iter().enumerate() {
            let score = sigmoid(logits.0[b * n_labels + li]);
            if score >= score_th {
                candidates.push(ScoredBox {
                    bbox: vec![x0, y0, x1, y1],
                    label: label.clone(),
                    score,
                });
            }
        }
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(nms(candidates, nms_th))
}

fn sigmoid(x: f32) -> f32 { 1.0 / (1.0 + (-x).exp()) }

fn nms(boxes: Vec<ScoredBox>, iou_th: f32) -> Vec<ScoredBox> {
    let mut kept: Vec<ScoredBox> = Vec::new();
    for b in boxes {
        let drop = kept.iter().any(|k| k.label == b.label && iou(&b.bbox, &k.bbox) > iou_th);
        if !drop {
            kept.push(b);
        }
    }
    kept
}

fn iou(a: &[f32], b: &[f32]) -> f32 {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = a[2].min(b[2]);
    let y1 = a[3].min(b[3]);
    if x1 <= x0 || y1 <= y0 { return 0.0; }
    let inter = (x1 - x0) * (y1 - y0);
    let aa = (a[2] - a[0]) * (a[3] - a[1]);
    let bb = (b[2] - b[0]) * (b[3] - b[1]);
    inter / (aa + bb - inter + 1e-6)
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, DetectError> {
    let fmt = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, fmt).map_err(|e| {
        DetectError::InvalidInput(format!("{fmt:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage { width, height, rgb: rgb.into_raw() })
}

fn resize_bilinear_u8(
    rgb: &[u8], sw: u32, sh: u32, tw: u32, th: u32,
) -> (Vec<u8>, u32, u32) {
    let sx = sw as f32 / tw as f32;
    let sy = sh as f32 / th as f32;
    let mut out = vec![0u8; (tw * th * 3) as usize];
    for y in 0..th {
        let fy = ((y as f32 + 0.5) * sy - 0.5).max(0.0).min(sh as f32 - 1.0);
        let y0 = fy as u32;
        for x in 0..tw {
            let fx = ((x as f32 + 0.5) * sx - 0.5).max(0.0).min(sw as f32 - 1.0);
            let x0 = fx as u32;
            let src = ((y0 * sw + x0) * 3) as usize;
            let dst = ((y * tw + x) * 3) as usize;
            out[dst] = rgb[src];
            out[dst + 1] = rgb[src + 1];
            out[dst + 2] = rgb[src + 2];
        }
    }
    (out, tw, th)
}

fn normalise_clip_chw(rgb: &[u8], w: u32, h: u32) -> Vec<f32> {
    let n = (w * h) as usize;
    let mut planes: [Vec<f32>; 3] = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for i in 0..n {
        planes[0].push((rgb[i * 3] as f32 / 255.0 - MEAN_R) / STD_R);
        planes[1].push((rgb[i * 3 + 1] as f32 / 255.0 - MEAN_G) / STD_G);
        planes[2].push((rgb[i * 3 + 2] as f32 / 255.0 - MEAN_B) / STD_B);
    }
    let mut out = Vec::with_capacity(3 * n);
    for p in planes { out.extend(p); }
    out
}

fn take_named_f32(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), DetectError> {
    let nt = outputs.iter().find(|o| o.name == name).ok_or_else(|| {
        DetectError::InferenceFailed(format!("output not found: {name}"))
    })?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => return Err(DetectError::InferenceFailed(format!("non-f32: {other:?}"))),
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
