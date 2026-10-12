// LayoutLMv3 document-layout semantic guest (T3).
// Exports `tegmentum:ai/document-layout`.  First-cut shape: run
// LayoutLMv3 as a vision-only classifier (bounding-box regression +
// kind classification per anchor).  The caller OCRs the page itself
// before calling for a text-anchored version; this crate's first cut
// uses the model's vision backbone output.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "document-layouter",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::document_layout::{
    Guest, Image, ImageFormat, Layout, LayoutElement, LayoutError,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "layoutlmv3";
const INPUT_SIZE: u32 = 224;

// LayoutLMv3's publication: ADE20K-trained layout head.  Default
// label set when the model's id2label is missing.
const DEFAULT_KINDS: &[&str] = &[
    "paragraph", "title", "list", "table", "figure",
    "signature", "page-header", "page-footer", "other",
];

impl Guest for Component {
    fn analyze(input: Image) -> Result<Layout, LayoutError> {
        analyze_impl(&input)
    }
}

fn analyze_impl(input: &Image) -> Result<Layout, LayoutError> {
    if input.data.is_empty() {
        return Err(LayoutError::InvalidInput("image bytes empty".into()));
    }
    let decoded = decode_rgb(&input.data, input.format)?;
    let (resized, _, _) = resize_bilinear_u8(
        &decoded.rgb, decoded.width, decoded.height, INPUT_SIZE, INPUT_SIZE,
    );
    let chw = normalise_imagenet_chw(&resized, INPUT_SIZE, INPUT_SIZE);

    let model = inf::load(MODEL_NAME).map_err(|e| {
        LayoutError::InferenceFailed(format!("load: {}", err_display(&e)))
    })?;
    let in_tensor = NamedTensor {
        name: "pixel_values".into(),
        value: Tensor {
            shape: vec![1, 3, INPUT_SIZE, INPUT_SIZE],
            data: TensorData::Float32(chw),
        },
    };
    let outputs = inf::invoke(&model, "default", &[in_tensor]).map_err(|e| {
        LayoutError::InferenceFailed(format!("invoke: {}", err_display(&e)))
    })?;

    // Expected outputs:
    //   `logits`     (1, N_anchors, N_kinds)
    //   `pred_boxes` (1, N_anchors, 4)   normalized
    let logits = take_named_f32(&outputs, "logits")
        .or_else(|_| take_first_f32(&outputs))?;
    let boxes_opt = take_named_f32(&outputs, "pred_boxes");

    let kinds = resolve_kinds(&model, 9);
    let (n_anchors, n_kinds) = match (&logits.1, boxes_opt.as_ref().map(|b| &b.1)) {
        (shape, _) if shape.len() == 3 => (shape[1] as usize, shape[2] as usize),
        _ => (logits.0.len() / kinds.len(), kinds.len()),
    };
    let mut elements: Vec<LayoutElement> = Vec::new();
    for a in 0..n_anchors {
        let (best_k, best_s) = argmax_softmax(&logits.0[a * n_kinds..(a + 1) * n_kinds]);
        if best_s < 0.3 { continue; }
        let bbox = if let Ok((bx, _)) = &boxes_opt {
            let base = a * 4;
            let cx = bx[base];
            let cy = bx[base + 1];
            let w = bx[base + 2];
            let h = bx[base + 3];
            vec![
                (cx - w / 2.0) * decoded.width as f32,
                (cy - h / 2.0) * decoded.height as f32,
                (cx + w / 2.0) * decoded.width as f32,
                (cy + h / 2.0) * decoded.height as f32,
            ]
        } else {
            vec![0.0, 0.0, decoded.width as f32, decoded.height as f32]
        };
        elements.push(LayoutElement {
            bbox,
            kind: kinds.get(best_k).cloned().unwrap_or_else(|| format!("KIND_{best_k}")),
            confidence: best_s,
            text: String::new(),
        });
    }
    Ok(Layout {
        elements,
        page_width: decoded.width,
        page_height: decoded.height,
    })
}

fn argmax_softmax(logits: &[f32]) -> (usize, f32) {
    let max_l = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = logits.iter().map(|v| (v - max_l).exp()).collect();
    let sum: f32 = exps.iter().sum();
    let mut best = 0;
    let mut best_v = f32::NEG_INFINITY;
    for (i, v) in exps.iter().enumerate() {
        if *v > best_v { best_v = *v; best = i; }
    }
    (best, if sum > 0.0 { best_v / sum } else { 0.0 })
}

fn resolve_kinds(model: &inf::Model, n: usize) -> Vec<String> {
    let Some(bytes) = model.metadata("config.json") else {
        return DEFAULT_KINDS.iter().take(n).map(|s| s.to_string()).collect();
    };
    let Ok(json) = std::str::from_utf8(&bytes) else {
        return DEFAULT_KINDS.iter().take(n).map(|s| s.to_string()).collect();
    };
    let Some(start) = json.find("\"id2label\"") else {
        return DEFAULT_KINDS.iter().take(n).map(|s| s.to_string()).collect();
    };
    let sub = &json[start..];
    let (Some(open), Some(close)) = (sub.find('{'), sub.find('}')) else {
        return DEFAULT_KINDS.iter().take(n).map(|s| s.to_string()).collect();
    };
    let body = &sub[open + 1..close];
    let mut out = vec![String::new(); n];
    for part in body.split(',') {
        let mut kv = part.split(':');
        let (Some(k), Some(v)) = (kv.next(), kv.next()) else { continue };
        let key = k.trim().trim_matches('"');
        let val = v.trim().trim_matches('"');
        if let Ok(idx) = key.parse::<usize>() {
            if idx < n {
                out[idx] = val.to_string();
            }
        }
    }
    for (i, l) in out.iter_mut().enumerate() {
        if l.is_empty() {
            *l = DEFAULT_KINDS.get(i).map(|s| s.to_string()).unwrap_or_else(|| format!("KIND_{i}"));
        }
    }
    out
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, LayoutError> {
    let fmt = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, fmt).map_err(|e| {
        LayoutError::InvalidInput(format!("{fmt:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage { width, height, rgb: rgb.into_raw() })
}

fn resize_bilinear_u8(rgb: &[u8], sw: u32, sh: u32, tw: u32, th: u32) -> (Vec<u8>, u32, u32) {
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

fn normalise_imagenet_chw(rgb: &[u8], w: u32, h: u32) -> Vec<f32> {
    let n = (w * h) as usize;
    let mut planes: [Vec<f32>; 3] = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for i in 0..n {
        planes[0].push((rgb[i * 3] as f32 / 255.0 - 0.485) / 0.229);
        planes[1].push((rgb[i * 3 + 1] as f32 / 255.0 - 0.456) / 0.224);
        planes[2].push((rgb[i * 3 + 2] as f32 / 255.0 - 0.406) / 0.225);
    }
    let mut out = Vec::with_capacity(3 * n);
    for p in planes { out.extend(p); }
    out
}

fn take_named_f32(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), LayoutError> {
    let nt = outputs.iter().find(|o| o.name == name).ok_or_else(|| {
        LayoutError::InferenceFailed(format!("output not found: {name}"))
    })?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => return Err(LayoutError::InferenceFailed(format!("non-f32: {other:?}"))),
    };
    Ok((data, nt.value.shape.clone()))
}

fn take_first_f32(outputs: &[NamedTensor]) -> Result<(Vec<f32>, Vec<u32>), LayoutError> {
    let nt = outputs
        .iter()
        .find(|o| matches!(o.value.data, TensorData::Float32(_)))
        .ok_or_else(|| LayoutError::InferenceFailed("no f32 output".into()))?;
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
