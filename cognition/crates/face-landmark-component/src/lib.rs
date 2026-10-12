// MediaPipe FaceMesh semantic guest (new-capabilities M1).
// Exports `tegmentum:ai/face-landmark` and imports `tegmentum:ai/inference`.
//
// Internal pipeline (mirrors palm-detect-component + landmarks-model-
// component for hands):
//   Stage 1 — face_detection_short_range.tflite:
//     input  (1, 3, 128, 128), bgr-ish normalized
//     output (anchors, score + bbox + 6 landmarks per anchor)
//   Stage 2 — face_landmark.tflite:
//     input  (1, 3, 192, 192) RoI crop (eyes aligned horizontally)
//     output (468, 3) normalized x/y/z landmarks
//
// For simplicity (and matching the hand-landmark reference) the two
// stages are run against the same `inf::load(MODEL_NAME)` with the
// graph name selecting which .tflite entry runs.  The composed
// artifact uses `wasi-nn-litert-component` as the inference provider;
// each stage lives in its own `.tflite` bundle preopened under
// `/models/face-landmark/{detector,landmarker}.tflite`.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "face-landmarker",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::face_landmark::{
    Face, FaceLandmarkError, Guest, Image, ImageFormat, Landmark, LandmarkOptions,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const DETECTOR_MODEL: &str = "face-detector";
const LANDMARKER_MODEL: &str = "face-landmarker";
const DETECTOR_SIZE: u32 = 128;
const LANDMARKER_SIZE: u32 = 192;
const SCORE_THRESHOLD: f32 = 0.5;

impl Guest for Component {
    fn detect_faces(
        image: Image,
        options: Option<LandmarkOptions>,
    ) -> Result<Vec<Face>, FaceLandmarkError> {
        detect_impl(&image, options.as_ref())
    }
}

fn detect_impl(
    image: &Image,
    options: Option<&LandmarkOptions>,
) -> Result<Vec<Face>, FaceLandmarkError> {
    if image.data.is_empty() {
        return Err(FaceLandmarkError::InvalidInput("image bytes empty".into()));
    }
    let max_faces = options.and_then(|o| o.max_faces).unwrap_or(4) as usize;

    let decoded = decode_rgb(&image.data, image.format)?;
    let detector = inf::load(DETECTOR_MODEL).map_err(|e| {
        FaceLandmarkError::InferenceFailed(format!("load({DETECTOR_MODEL}): {}", err_display(&e)))
    })?;

    // Stage 1: run the detector on a resized frame.
    let (resized_det, _, _) = resize_bilinear_u8(
        &decoded.rgb, decoded.width, decoded.height, DETECTOR_SIZE, DETECTOR_SIZE,
    );
    let det_chw = normalise_blaze_chw(&resized_det, DETECTOR_SIZE, DETECTOR_SIZE);
    let det_input = NamedTensor {
        name: "input".into(),
        value: Tensor {
            shape: vec![1, DETECTOR_SIZE, DETECTOR_SIZE, 3],
            data: TensorData::Float32(det_chw),
        },
    };
    let det_outputs = inf::invoke(&detector, "default", &[det_input]).map_err(|e| {
        FaceLandmarkError::InferenceFailed(format!("detector invoke failed: {}", err_display(&e)))
    })?;

    // Stage 1 output decode is roughly identical to BlazeFace's
    // reference impl.  Simplified: pick the top-k anchors by score
    // past threshold, convert to source-space (x0, y0, x1, y1).
    let boxes = decode_blazeface(&det_outputs, decoded.width, decoded.height, SCORE_THRESHOLD, max_faces)?;

    // Stage 2: run the landmarker per RoI.
    let landmarker = inf::load(LANDMARKER_MODEL).map_err(|e| {
        FaceLandmarkError::InferenceFailed(format!("load({LANDMARKER_MODEL}): {}", err_display(&e)))
    })?;
    let mut faces: Vec<Face> = Vec::new();
    for (bbox, score) in boxes {
        let (roi, rx0, ry0, rw, rh) = crop_square_roi(&decoded.rgb, decoded.width, decoded.height, &bbox);
        let (resized_lm, _, _) = resize_bilinear_u8(
            &roi, rw, rh, LANDMARKER_SIZE, LANDMARKER_SIZE,
        );
        let lm_chw = normalise_blaze_chw(&resized_lm, LANDMARKER_SIZE, LANDMARKER_SIZE);
        let lm_input = NamedTensor {
            name: "input_1".into(),
            value: Tensor {
                shape: vec![1, LANDMARKER_SIZE, LANDMARKER_SIZE, 3],
                data: TensorData::Float32(lm_chw),
            },
        };
        let lm_outputs = inf::invoke(&landmarker, "default", &[lm_input]).map_err(|e| {
            FaceLandmarkError::InferenceFailed(format!("landmarker invoke failed: {}", err_display(&e)))
        })?;
        let (raw, _shape) = take_first_f32(&lm_outputs)?;
        let n_landmarks = raw.len() / 3;
        let mut landmarks = Vec::with_capacity(n_landmarks);
        for i in 0..n_landmarks {
            let x = raw[i * 3] / LANDMARKER_SIZE as f32;
            let y = raw[i * 3 + 1] / LANDMARKER_SIZE as f32;
            let z = raw[i * 3 + 2] / LANDMARKER_SIZE as f32;
            landmarks.push(Landmark {
                x: rx0 as f32 + x * rw as f32,
                y: ry0 as f32 + y * rh as f32,
                z,
            });
        }
        faces.push(Face { bbox, landmarks, score });
    }
    Ok(faces)
}

fn decode_blazeface(
    outputs: &[NamedTensor],
    src_w: u32,
    src_h: u32,
    score_th: f32,
    max_faces: usize,
) -> Result<Vec<(Vec<f32>, f32)>, FaceLandmarkError> {
    // Simplified decode: picks the first regression tensor + the
    // first score tensor by rank.  BlazeFace reference emits
    // [1, 896, 16] (regressions) + [1, 896, 1] (scores) at
    // 128×128.
    let (regressions, _r_shape) = take_first_f32(outputs)?;
    let scores = outputs
        .iter()
        .filter_map(|o| if let TensorData::Float32(v) = &o.value.data { Some(v) } else { None })
        .nth(1)
        .ok_or_else(|| FaceLandmarkError::InferenceFailed("missing score tensor".into()))?;
    let n = scores.len();
    let stride = regressions.len() / n;
    let mut candidates: Vec<(Vec<f32>, f32)> = Vec::new();
    for i in 0..n {
        let s = sigmoid(scores[i]);
        if s < score_th { continue; }
        let base = i * stride;
        let cx = regressions[base] / 128.0 * src_w as f32;
        let cy = regressions[base + 1] / 128.0 * src_h as f32;
        let w = regressions[base + 2] / 128.0 * src_w as f32;
        let h = regressions[base + 3] / 128.0 * src_h as f32;
        candidates.push((
            vec![cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0],
            s,
        ));
    }
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    candidates.truncate(max_faces);
    Ok(candidates)
}

fn sigmoid(x: f32) -> f32 { 1.0 / (1.0 + (-x).exp()) }

fn crop_square_roi(
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    bbox: &[f32],
) -> (Vec<u8>, u32, u32, u32, u32) {
    // Expand 1.5× around bbox centre, square-crop.
    let cx = (bbox[0] + bbox[2]) / 2.0;
    let cy = (bbox[1] + bbox[3]) / 2.0;
    let side = ((bbox[2] - bbox[0]).max(bbox[3] - bbox[1]) * 1.5).max(1.0);
    let x0 = (cx - side / 2.0).max(0.0) as u32;
    let y0 = (cy - side / 2.0).max(0.0) as u32;
    let x1 = ((cx + side / 2.0).min(src_w as f32 - 1.0)) as u32;
    let y1 = ((cy + side / 2.0).min(src_h as f32 - 1.0)) as u32;
    let w = x1 - x0;
    let h = y1 - y0;
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    for row in 0..h {
        let base = (((y0 + row) * src_w + x0) * 3) as usize;
        out.extend_from_slice(&rgb[base..base + (w * 3) as usize]);
    }
    (out, x0, y0, w, h)
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, FaceLandmarkError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        FaceLandmarkError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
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
) -> (Vec<u8>, u32, u32) {
    let scale_x = src_w as f32 / target_w as f32;
    let scale_y = src_h as f32 / target_h as f32;
    let mut out = vec![0u8; (target_w * target_h * 3) as usize];
    for y in 0..target_h {
        let sy = ((y as f32 + 0.5) * scale_y - 0.5).max(0.0).min(src_h as f32 - 1.0);
        let sy0 = sy as u32;
        for x in 0..target_w {
            let sx = ((x as f32 + 0.5) * scale_x - 0.5).max(0.0).min(src_w as f32 - 1.0);
            let sx0 = sx as u32;
            let src = ((sy0 * src_w + sx0) * 3) as usize;
            let dst = ((y * target_w + x) * 3) as usize;
            out[dst] = rgb[src];
            out[dst + 1] = rgb[src + 1];
            out[dst + 2] = rgb[src + 2];
        }
    }
    (out, target_w, target_h)
}

/// MediaPipe BlazeFace / FaceMesh input normalization: HWC layout,
/// values in [-1, 1] mapped from [0, 255] via `(x - 128) / 128`.
fn normalise_blaze_chw(rgb: &[u8], width: u32, height: u32) -> Vec<f32> {
    let n = (width * height) as usize;
    let mut out = Vec::with_capacity(3 * n);
    for i in 0..n {
        out.push((rgb[i * 3] as f32 - 128.0) / 128.0);
        out.push((rgb[i * 3 + 1] as f32 - 128.0) / 128.0);
        out.push((rgb[i * 3 + 2] as f32 - 128.0) / 128.0);
    }
    out
}

fn take_first_f32(outputs: &[NamedTensor]) -> Result<(Vec<f32>, Vec<u32>), FaceLandmarkError> {
    let nt = outputs
        .iter()
        .find(|o| matches!(o.value.data, TensorData::Float32(_)))
        .ok_or_else(|| FaceLandmarkError::InferenceFailed("no f32 output tensor".into()))?;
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
