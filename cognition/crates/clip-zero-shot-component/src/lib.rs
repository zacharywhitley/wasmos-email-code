// CLIP ViT-B/32 zero-shot image classification semantic guest.
// Exports `tegmentum:ai/zero-shot-image-classify`.
//
// Pipeline:
//   1. decode image → 224×224 (CLIP's input), CLIP-normalized CHW
//   2. forward vision_model → image_embed (shape [1, 512])
//   3. tokenize each candidate label via a CLIP-style prompt
//      ("a photo of a <label>")
//   4. forward text_model (batched over labels) → text_embeds [N, 512]
//   5. L2-normalize each embed; compute cosine similarities
//   6. softmax with the model's temperature; return sorted labels

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "clip-zero-shot",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::zero_shot_image_classify::{
    ClassifyError, ClassifyOptions, Guest, Image, ImageFormat, ScoredLabel,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

struct Component;

const VISION_MODEL_NAME: &str = "clip-vision";
const TEXT_MODEL_NAME: &str = "clip-text";

const CLIP_INPUT_SIZE: u32 = 224;
const CLIP_TEMPERATURE: f32 = 100.0;
const CLIP_SEQ_LEN: usize = 77;
const CLIP_PROMPT_PREFIX: &str = "a photo of a ";

// CLIP's own ImageNet-style normalisation (DIFFERENT from ImageNet
// defaults; CLIP uses the OpenAI pre-trained statistics).
const MEAN_R: f32 = 0.48145466;
const MEAN_G: f32 = 0.4578275;
const MEAN_B: f32 = 0.40821073;
const STD_R: f32 = 0.26862954;
const STD_G: f32 = 0.26130258;
const STD_B: f32 = 0.27577711;

impl Guest for Component {
    fn classify(
        image: Image,
        labels: Vec<String>,
        options: Option<ClassifyOptions>,
    ) -> Result<Vec<ScoredLabel>, ClassifyError> {
        classify_impl(&image, &labels, options.as_ref())
    }
}

fn classify_impl(
    image: &Image,
    labels: &[String],
    options: Option<&ClassifyOptions>,
) -> Result<Vec<ScoredLabel>, ClassifyError> {
    if image.data.is_empty() {
        return Err(ClassifyError::InvalidInput("image bytes empty".into()));
    }
    if labels.is_empty() {
        return Err(ClassifyError::InvalidInput("labels list is empty".into()));
    }
    let temperature = options
        .and_then(|o| o.temperature)
        .unwrap_or(CLIP_TEMPERATURE);

    // --- vision pass ---
    let decoded = decode_rgb(&image.data, image.format)?;
    let (resized, _, _) = resize_bilinear_u8(
        &decoded.rgb,
        decoded.width,
        decoded.height,
        CLIP_INPUT_SIZE,
        CLIP_INPUT_SIZE,
    )?;
    let chw = normalise_to_chw(&resized, CLIP_INPUT_SIZE, CLIP_INPUT_SIZE);
    let vision = inf::load(VISION_MODEL_NAME).map_err(|e| {
        ClassifyError::InferenceFailed(format!(
            "load({VISION_MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;
    let vision_input = NamedTensor {
        name: "pixel_values".into(),
        value: Tensor {
            shape: vec![1, 3, CLIP_INPUT_SIZE, CLIP_INPUT_SIZE],
            data: TensorData::Float32(chw),
        },
    };
    let vision_outputs = inf::invoke(&vision, "default", &[vision_input]).map_err(|e| {
        ClassifyError::InferenceFailed(format!("vision invoke failed: {}", err_display(&e)))
    })?;
    let (image_embed, _shape) = take_first_f32(&vision_outputs)?;
    let image_embed = l2_normalise(&image_embed);

    // --- text pass ---
    let text_model = inf::load(TEXT_MODEL_NAME).map_err(|e| {
        ClassifyError::InferenceFailed(format!(
            "load({TEXT_MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;
    let tokenizer_bytes = text_model.metadata("tokenizer.json").ok_or_else(|| {
        ClassifyError::InferenceFailed("tokenizer.json not found".into())
    })?;
    let tokenizer = TokenizerHandle::from_bytes(&tokenizer_bytes).map_err(|e| {
        ClassifyError::InferenceFailed(format!("tokenizer parse: {e:?}"))
    })?;

    let n = labels.len();
    let mut ids_flat: Vec<i64> = Vec::with_capacity(n * CLIP_SEQ_LEN);
    let mut mask_flat: Vec<i64> = Vec::with_capacity(n * CLIP_SEQ_LEN);
    for label in labels {
        let prompt = format!("{CLIP_PROMPT_PREFIX}{label}");
        let enc = tokenizer.encode(&prompt).map_err(|e| {
            ClassifyError::InferenceFailed(format!("tokenizer.encode: {e:?}"))
        })?;
        let ids = &enc.ids;
        for i in 0..CLIP_SEQ_LEN {
            if i < ids.len() {
                ids_flat.push(ids[i] as i64);
                mask_flat.push(1);
            } else {
                ids_flat.push(0);
                mask_flat.push(0);
            }
        }
    }
    let shape = vec![n as u32, CLIP_SEQ_LEN as u32];
    let text_inputs = vec![
        NamedTensor {
            name: "input_ids".into(),
            value: Tensor { shape: shape.clone(), data: TensorData::Int64(ids_flat) },
        },
        NamedTensor {
            name: "attention_mask".into(),
            value: Tensor { shape, data: TensorData::Int64(mask_flat) },
        },
    ];
    let text_outputs = inf::invoke(&text_model, "default", &text_inputs).map_err(|e| {
        ClassifyError::InferenceFailed(format!("text invoke failed: {}", err_display(&e)))
    })?;
    let (text_embeds, text_shape) = take_first_f32(&text_outputs)?;
    let d = if text_shape.len() >= 2 { text_shape[text_shape.len() - 1] as usize } else { 512 };

    // Cosine sim + temperature softmax.
    let mut logits: Vec<f32> = Vec::with_capacity(n);
    for i in 0..n {
        let text_slice = &text_embeds[i * d..(i + 1) * d];
        let text_norm = l2_normalise(text_slice);
        let mut dot = 0.0;
        for j in 0..d {
            dot += image_embed[j] * text_norm[j];
        }
        logits.push(dot * temperature);
    }
    let max_logit = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let mut exps: Vec<f32> = logits.iter().map(|v| (v - max_logit).exp()).collect();
    let sum: f32 = exps.iter().sum();
    if sum > 0.0 {
        for e in &mut exps { *e /= sum; }
    }

    let mut scored: Vec<ScoredLabel> = labels
        .iter()
        .zip(exps.iter())
        .map(|(l, s)| ScoredLabel { label: l.clone(), score: *s })
        .collect();
    scored.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(scored)
}

fn l2_normalise(v: &[f32]) -> Vec<f32> {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 { v.iter().map(|x| x / norm).collect() } else { v.to_vec() }
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, ClassifyError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        ClassifyError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage { width, height, rgb: rgb.into_raw() })
}

fn resize_bilinear_u8(
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Result<(Vec<u8>, u32, u32), ClassifyError> {
    let scale_x = src_w as f32 / target_w as f32;
    let scale_y = src_h as f32 / target_h as f32;
    let mut out = vec![0u8; (target_w * target_h * 3) as usize];
    for y in 0..target_h {
        let sy = (y as f32 + 0.5) * scale_y - 0.5;
        let sy0 = sy.floor().max(0.0) as u32;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let ty = (sy - sy0 as f32).clamp(0.0, 1.0);
        for x in 0..target_w {
            let sx = (x as f32 + 0.5) * scale_x - 0.5;
            let sx0 = sx.floor().max(0.0) as u32;
            let sx1 = (sx0 + 1).min(src_w - 1);
            let tx = (sx - sx0 as f32).clamp(0.0, 1.0);
            let a = pixel(rgb, src_w, sx0, sy0);
            let b = pixel(rgb, src_w, sx1, sy0);
            let c = pixel(rgb, src_w, sx0, sy1);
            let d = pixel(rgb, src_w, sx1, sy1);
            let dst_idx = ((y * target_w + x) * 3) as usize;
            for ch in 0..3 {
                let top = a[ch] as f32 * (1.0 - tx) + b[ch] as f32 * tx;
                let bot = c[ch] as f32 * (1.0 - tx) + d[ch] as f32 * tx;
                let v = top * (1.0 - ty) + bot * ty;
                out[dst_idx + ch] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok((out, target_w, target_h))
}

fn pixel(rgb: &[u8], stride_w: u32, x: u32, y: u32) -> [u8; 3] {
    let idx = ((y * stride_w + x) * 3) as usize;
    [rgb[idx], rgb[idx + 1], rgb[idx + 2]]
}

fn normalise_to_chw(rgb: &[u8], width: u32, height: u32) -> Vec<f32> {
    let n = (width * height) as usize;
    let mut planes: [Vec<f32>; 3] = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for i in 0..n {
        let r = rgb[i * 3] as f32 / 255.0;
        let g = rgb[i * 3 + 1] as f32 / 255.0;
        let b = rgb[i * 3 + 2] as f32 / 255.0;
        planes[0].push((r - MEAN_R) / STD_R);
        planes[1].push((g - MEAN_G) / STD_G);
        planes[2].push((b - MEAN_B) / STD_B);
    }
    let mut out = Vec::with_capacity(3 * n);
    for plane in planes {
        out.extend(plane);
    }
    out
}

fn take_first_f32(outputs: &[NamedTensor]) -> Result<(Vec<f32>, Vec<u32>), ClassifyError> {
    let nt = outputs
        .iter()
        .find(|o| matches!(o.value.data, TensorData::Float32(_)))
        .ok_or_else(|| ClassifyError::InferenceFailed("no f32 output tensor".into()))?;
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
