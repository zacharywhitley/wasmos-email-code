// MediaPipe Pose / MoveNet semantic guest.  Exports
// `tegmentum:ai/pose-landmark`.
//
// First-cut shape: MoveNet single-pose.  Input (1, 192, 192, 3) HWC
// uint8-ish [0, 255]; output (1, 1, 17, 3) = 17 COCO keypoints each
// (y, x, score) in normalized coordinates.  BlazePose can slot in
// later via output-shape auto-detect (33 keypoints vs 17).

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "pose-landmarker",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::pose_landmark::{
    Guest, Image, ImageFormat, Keypoint, Pose, PoseLandmarkError, PoseOptions,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "movenet";
const INPUT_SIZE: u32 = 192;

impl Guest for Component {
    fn detect_poses(
        image: Image,
        _options: Option<PoseOptions>,
    ) -> Result<Vec<Pose>, PoseLandmarkError> {
        detect_impl(&image)
    }
}

fn detect_impl(image: &Image) -> Result<Vec<Pose>, PoseLandmarkError> {
    if image.data.is_empty() {
        return Err(PoseLandmarkError::InvalidInput("image bytes empty".into()));
    }
    let decoded = decode_rgb(&image.data, image.format)?;
    let (resized, _, _) = resize_bilinear_u8(
        &decoded.rgb,
        decoded.width,
        decoded.height,
        INPUT_SIZE,
        INPUT_SIZE,
    );
    // MoveNet expects uint8 input packed as f32 [0, 255] HWC.
    let mut hwc: Vec<f32> = Vec::with_capacity((INPUT_SIZE * INPUT_SIZE * 3) as usize);
    for b in &resized {
        hwc.push(*b as f32);
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        PoseLandmarkError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;
    let input = NamedTensor {
        name: "input".into(),
        value: Tensor {
            shape: vec![1, INPUT_SIZE, INPUT_SIZE, 3],
            data: TensorData::Float32(hwc),
        },
    };
    let outputs = inf::invoke(&model, "default", &[input]).map_err(|e| {
        PoseLandmarkError::InferenceFailed(format!("invoke failed: {}", err_display(&e)))
    })?;
    let (raw, shape) = take_first_f32(&outputs)?;
    // Expected shape (1, 1, 17, 3).  Flattened as 51 floats.
    let n = shape.iter().product::<u32>() as usize / 3;
    let mut keypoints = Vec::with_capacity(n);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut sum_score = 0.0;
    for i in 0..n {
        let y = raw[i * 3] * decoded.height as f32;
        let x = raw[i * 3 + 1] * decoded.width as f32;
        let s = raw[i * 3 + 2];
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
        sum_score += s;
        keypoints.push(Keypoint { x, y, visibility: s });
    }
    let avg_score = if n > 0 { sum_score / n as f32 } else { 0.0 };
    Ok(vec![Pose {
        bbox: vec![min_x, min_y, max_x, max_y],
        keypoints,
        score: avg_score,
    }])
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, PoseLandmarkError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        PoseLandmarkError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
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

fn take_first_f32(outputs: &[NamedTensor]) -> Result<(Vec<f32>, Vec<u32>), PoseLandmarkError> {
    let nt = outputs
        .iter()
        .find(|o| matches!(o.value.data, TensorData::Float32(_)))
        .ok_or_else(|| PoseLandmarkError::InferenceFailed("no f32 output tensor".into()))?;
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
