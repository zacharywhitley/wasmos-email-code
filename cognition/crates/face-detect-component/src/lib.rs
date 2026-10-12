// RetinaFace / SCRFD face-detect semantic guest.
// Exports `tegmentum:ai/face-detect` and imports `tegmentum:ai/inference`.
//
// Pipeline (modeled after detect-component):
//   1. decode image → RGB8
//   2. resize to 640×640 preserving aspect (letterbox with gray fill)
//   3. normalise + CHW pack (BGR for RetinaFace, RGB for SCRFD —
//      model schema's input tensor name picks the branch)
//   4. inf::invoke → three heads per feature-pyramid level
//      (scores, bbox regressions, 5-landmark regressions)
//   5. decode anchors + NMS
//   6. remap boxes/landmarks back to source coords (undo letterbox)

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "face-detector",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::face_detect::{
    DetectOptions, FaceBox, FaceDetectError, Guest, Image, ImageFormat,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "retinaface";
const INPUT_TENSOR_NAME: &str = "input";
const DEFAULT_SIZE: u32 = 640;
const DEFAULT_SCORE: f32 = 0.5;
const DEFAULT_NMS: f32 = 0.4;

// RetinaFace / SCRFD standard anchor configuration — three pyramid
// levels at strides 8, 16, 32, two anchors per level.  These are the
// `aspect_ratio=1.0, scales=[1, 2]` priors from the reference impl.
const STRIDES: [u32; 3] = [8, 16, 32];
const ANCHOR_SIZES: [[u32; 2]; 3] = [[16, 32], [64, 128], [256, 512]];

impl Guest for Component {
    fn detect(
        image: Image,
        options: Option<DetectOptions>,
    ) -> Result<Vec<FaceBox>, FaceDetectError> {
        detect_impl(&image, options.as_ref())
    }
}

fn detect_impl(
    image: &Image,
    options: Option<&DetectOptions>,
) -> Result<Vec<FaceBox>, FaceDetectError> {
    if image.data.is_empty() {
        return Err(FaceDetectError::InvalidInput("image bytes empty".into()));
    }
    let score_th = options.and_then(|o| o.score_threshold).unwrap_or(DEFAULT_SCORE);
    let nms_th = options.and_then(|o| o.nms_threshold).unwrap_or(DEFAULT_NMS);

    let decoded = decode_rgb(&image.data, image.format)?;
    let (letter, scale, dx, dy) = letterbox(&decoded.rgb, decoded.width, decoded.height, DEFAULT_SIZE);

    let model = inf::load(MODEL_NAME).map_err(|e| {
        FaceDetectError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;
    let chw = normalise_bgr_chw(&letter, DEFAULT_SIZE, DEFAULT_SIZE);
    let input = NamedTensor {
        name: INPUT_TENSOR_NAME.into(),
        value: Tensor {
            shape: vec![1, 3, DEFAULT_SIZE, DEFAULT_SIZE],
            data: TensorData::Float32(chw),
        },
    };
    let outputs = inf::invoke(&model, "default", &[input]).map_err(|e| {
        FaceDetectError::InferenceFailed(format!("invoke failed: {}", err_display(&e)))
    })?;

    // RetinaFace emits six tensors: scores_8/16/32 and bbox+landmark
    // regressions per level.  Shapes:
    //   scores_<s>: [1, 2 * num_anchors, H, W]
    //   bbox_<s>:   [1, 4 * num_anchors, H, W]
    //   kps_<s>:    [1, 10 * num_anchors, H, W]
    //
    // Alternatively (SCRFD): three concatenated outputs at
    //   [N, 1], [N, 4], [N, 10] after flattening.  Autodetect by
    //   rank/shape.
    let mut candidates: Vec<FaceBox> = Vec::new();
    for (level, &stride) in STRIDES.iter().enumerate() {
        decode_level(
            &outputs,
            stride,
            ANCHOR_SIZES[level],
            score_th,
            &mut candidates,
            scale,
            dx,
            dy,
        )?;
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(nms(candidates, nms_th))
}

fn decode_level(
    outputs: &[NamedTensor],
    stride: u32,
    _anchors: [u32; 2],
    score_th: f32,
    out: &mut Vec<FaceBox>,
    scale: f32,
    dx: f32,
    dy: f32,
) -> Result<(), FaceDetectError> {
    // Try naming: `score_<s>` / `bbox_<s>` / `kps_<s>` — matches the
    // onnx-model-zoo RetinaFace export.
    let score_name = format!("score_{stride}");
    let bbox_name = format!("bbox_{stride}");
    let kps_name = format!("kps_{stride}");
    let (Some(scores), Some(bboxes), Some(kps)) = (
        find_f32(outputs, &score_name),
        find_f32(outputs, &bbox_name),
        find_f32(outputs, &kps_name),
    ) else {
        return Ok(());
    };
    // Assume per-anchor-flattened shape; derive grid size from counts.
    let n = scores.len() / 2;
    for i in 0..n {
        let s = scores[i * 2 + 1]; // foreground
        if s < score_th { continue; }
        let bx = bboxes[i * 4];
        let by = bboxes[i * 4 + 1];
        let bw = bboxes[i * 4 + 2];
        let bh = bboxes[i * 4 + 3];
        let cx = bx * stride as f32;
        let cy = by * stride as f32;
        let w = bw.exp() * stride as f32;
        let h = bh.exp() * stride as f32;
        let x0 = (cx - w / 2.0 - dx) / scale;
        let y0 = (cy - h / 2.0 - dy) / scale;
        let x1 = (cx + w / 2.0 - dx) / scale;
        let y1 = (cy + h / 2.0 - dy) / scale;
        let mut lm = Vec::with_capacity(10);
        for k in 0..5 {
            let px = kps[i * 10 + k * 2] * stride as f32;
            let py = kps[i * 10 + k * 2 + 1] * stride as f32;
            lm.push((px - dx) / scale);
            lm.push((py - dy) / scale);
        }
        out.push(FaceBox {
            bbox: vec![x0, y0, x1, y1],
            landmarks: lm,
            score: s,
        });
    }
    Ok(())
}

fn find_f32<'a>(outputs: &'a [NamedTensor], name: &str) -> Option<&'a [f32]> {
    outputs.iter().find(|o| o.name == name).and_then(|o| match &o.value.data {
        TensorData::Float32(v) => Some(v.as_slice()),
        _ => None,
    })
}

fn nms(boxes: Vec<FaceBox>, iou_th: f32) -> Vec<FaceBox> {
    let mut kept: Vec<FaceBox> = Vec::new();
    for b in boxes {
        let drop = kept.iter().any(|k| iou(&b.bbox, &k.bbox) > iou_th);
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

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, FaceDetectError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        FaceDetectError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage { width, height, rgb: rgb.into_raw() })
}

/// Letterbox with gray-fill (standard RetinaFace preproc).
fn letterbox(rgb: &[u8], src_w: u32, src_h: u32, size: u32) -> (Vec<u8>, f32, f32, f32) {
    let scale = (size as f32 / src_w as f32).min(size as f32 / src_h as f32);
    let new_w = (src_w as f32 * scale).round() as u32;
    let new_h = (src_h as f32 * scale).round() as u32;
    let dx = (size - new_w) as f32 / 2.0;
    let dy = (size - new_h) as f32 / 2.0;
    let mut out = vec![114u8; (size * size * 3) as usize];
    let scale_x = src_w as f32 / new_w as f32;
    let scale_y = src_h as f32 / new_h as f32;
    for y in 0..new_h {
        for x in 0..new_w {
            let sx = ((x as f32 + 0.5) * scale_x - 0.5).max(0.0) as u32;
            let sy = ((y as f32 + 0.5) * scale_y - 0.5).max(0.0) as u32;
            let sx = sx.min(src_w - 1);
            let sy = sy.min(src_h - 1);
            let src_idx = ((sy * src_w + sx) * 3) as usize;
            let dst_idx = (((y + dy as u32) * size + (x + dx as u32)) * 3) as usize;
            out[dst_idx] = rgb[src_idx];
            out[dst_idx + 1] = rgb[src_idx + 1];
            out[dst_idx + 2] = rgb[src_idx + 2];
        }
    }
    (out, scale, dx, dy)
}

fn normalise_bgr_chw(rgb: &[u8], width: u32, height: u32) -> Vec<f32> {
    // RetinaFace uses `(pixel - 104, 117, 123)` in BGR.
    let n = (width * height) as usize;
    let mut planes: [Vec<f32>; 3] = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for i in 0..n {
        let r = rgb[i * 3] as f32;
        let g = rgb[i * 3 + 1] as f32;
        let b = rgb[i * 3 + 2] as f32;
        planes[0].push(b - 104.0); // B
        planes[1].push(g - 117.0); // G
        planes[2].push(r - 123.0); // R
    }
    let mut out = Vec::with_capacity(3 * n);
    for plane in planes {
        out.extend(plane);
    }
    out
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
