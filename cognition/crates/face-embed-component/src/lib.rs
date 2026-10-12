// Face embedding semantic guest (T4).
// Exports `tegmentum:ai/face-embed`.
//
// First-cut shape: treats the whole input as a cropped face, resizes
// to the model's input (160×160 for FaceNet, 112×112 for ArcFace),
// forwards, L2-normalizes.  A future revision composes with M3
// face-detect internally to emit one embedding per detected face.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "face-embedder",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::face_embed::{
    FaceEmbedError, FaceEmbedding, Guest, Image, ImageFormat,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "facenet";
const DEFAULT_SIZE: u32 = 160;

impl Guest for Component {
    fn embed(input: Image) -> Result<Vec<FaceEmbedding>, FaceEmbedError> {
        embed_impl(&input)
    }
}

fn embed_impl(input: &Image) -> Result<Vec<FaceEmbedding>, FaceEmbedError> {
    if input.data.is_empty() {
        return Err(FaceEmbedError::InvalidInput("image bytes empty".into()));
    }
    let decoded = decode_rgb(&input.data, input.format)?;
    let model = inf::load(MODEL_NAME).map_err(|e| {
        FaceEmbedError::InferenceFailed(format!("load: {}", err_display(&e)))
    })?;
    let target = discover_target_size(&model);
    let (resized, _, _) = resize_bilinear_u8(
        &decoded.rgb, decoded.width, decoded.height, target, target,
    );
    // FaceNet convention: (x - 127.5) / 128 in CHW.
    let n = (target * target) as usize;
    let mut planes: [Vec<f32>; 3] = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for i in 0..n {
        planes[0].push((resized[i * 3] as f32 - 127.5) / 128.0);
        planes[1].push((resized[i * 3 + 1] as f32 - 127.5) / 128.0);
        planes[2].push((resized[i * 3 + 2] as f32 - 127.5) / 128.0);
    }
    let mut chw: Vec<f32> = Vec::with_capacity(3 * n);
    for p in planes { chw.extend(p); }

    let in_tensor = NamedTensor {
        name: "input".into(),
        value: Tensor {
            shape: vec![1, 3, target, target],
            data: TensorData::Float32(chw),
        },
    };
    let outputs = inf::invoke(&model, "default", &[in_tensor]).map_err(|e| {
        FaceEmbedError::InferenceFailed(format!("invoke: {}", err_display(&e)))
    })?;
    let (vec_, shape) = take_first_f32(&outputs)?;
    // Expected shape (1, D) or (D,).  Flatten + L2-normalize.
    let flat = match shape.len() {
        1 => vec_,
        2 => vec_,
        _ => return Err(FaceEmbedError::InferenceFailed(format!(
            "unexpected embed shape {shape:?}"
        ))),
    };
    let normalized = l2_normalise(&flat);

    Ok(vec![FaceEmbedding {
        values: normalized,
        bbox: vec![0.0, 0.0, decoded.width as f32, decoded.height as f32],
    }])
}

fn discover_target_size(model: &inf::Model) -> u32 {
    let Some(schema) = model.schema("default".into()) else {
        return DEFAULT_SIZE;
    };
    let Some(input) = schema.inputs.iter().find(|s| s.name == "input") else {
        return DEFAULT_SIZE;
    };
    if input.shape.len() != 4 { return DEFAULT_SIZE; }
    match (&input.shape[2], &input.shape[3]) {
        (Dim::Fixed(h), Dim::Fixed(w)) if h == w => *h,
        _ => DEFAULT_SIZE,
    }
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

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, FaceEmbedError> {
    let fmt = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, fmt).map_err(|e| {
        FaceEmbedError::InvalidInput(format!("{fmt:?} decode failed: {e}"))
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

fn take_first_f32(outputs: &[NamedTensor]) -> Result<(Vec<f32>, Vec<u32>), FaceEmbedError> {
    let nt = outputs
        .iter()
        .find(|o| matches!(o.value.data, TensorData::Float32(_)))
        .ok_or_else(|| FaceEmbedError::InferenceFailed("no f32 output".into()))?;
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
