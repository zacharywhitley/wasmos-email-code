// Depth-Anything / DPT-family monocular-depth semantic guest.
// Exports `tegmentum:ai/depth` and imports `tegmentum:ai/inference`.
//
// Pipeline (mirrors detect-component's structure):
//   1. decode encoded image bytes to RGB8 (in-crate `image` codec)
//   2. resize to model input size (518x518 for Depth-Anything V2;
//      whatever the model's schema declares otherwise) — bilinear
//   3. normalise (ImageNet mean/std) + CHW pack
//   4. `inf::load(MODEL_NAME)` → `inf::invoke("default", ...)`
//   5. lift output f32 tensor, optionally per-image affine-align
//      to [0.0, 1.0] when the caller requested `normalized`
//   6. return `depth-field { data: <f32 LE row-major>, w, h, scale }`

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "depth-estimate",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::depth::{
    DepthError, DepthField, DepthScale, EstimateOptions, Guest, Image, ImageFormat,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

// Reference model family: Depth-Anything V2 (small/base/large).  All
// three declare a `[1, 3, 518, 518]` pixel input on their ONNX
// export; discover_target_size below reads the actual size off the
// graph schema, and falls back to 518 when the graph is symbolic
// or the schema isn't published.
const MODEL_NAME: &str = "depth-anything";
const INPUT_TENSOR_NAME: &str = "pixel_values";
const OUTPUT_TENSOR_NAME: &str = "depth";
const DEFAULT_TARGET_SIZE: u32 = 518;

// Depth-Anything patch size — resize target must be a multiple of
// 14 (DINOv2 backbone patch size).  Enforced by rounding down when
// falling back to a non-standard size.
const PATCH_MULTIPLE: u32 = 14;

// ImageNet normalisation.
const MEAN_R: f32 = 0.485;
const MEAN_G: f32 = 0.456;
const MEAN_B: f32 = 0.406;
const STD_R: f32 = 0.229;
const STD_G: f32 = 0.224;
const STD_B: f32 = 0.225;

impl Guest for Component {
    fn estimate(
        image: Image,
        options: Option<EstimateOptions>,
    ) -> Result<DepthField, DepthError> {
        estimate_impl(&image, options.as_ref())
    }
}

fn estimate_impl(
    image: &Image,
    options: Option<&EstimateOptions>,
) -> Result<DepthField, DepthError> {
    if image.data.is_empty() {
        return Err(DepthError::InvalidInput("image bytes empty".into()));
    }
    let requested_scale = options
        .and_then(|o| o.scale)
        .unwrap_or(DepthScale::Normalized);

    let decoded = decode_rgb(&image.data, image.format)?;
    if decoded.width == 0 || decoded.height == 0 {
        return Err(DepthError::InvalidInput(format!(
            "decoded image has zero dim: {}x{}",
            decoded.width, decoded.height
        )));
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        DepthError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;
    let target = discover_target_size(&model);
    let (resized, target_w, target_h) =
        resize_bilinear(&decoded.rgb, decoded.width, decoded.height, target, target)?;
    let chw = normalise_to_chw(&resized, target_w, target_h);

    let input_tensor = NamedTensor {
        name: INPUT_TENSOR_NAME.into(),
        value: Tensor {
            shape: vec![1, 3, target_h, target_w],
            data: TensorData::Float32(chw),
        },
    };

    let outputs = inf::invoke(&model, "default", &[input_tensor]).map_err(|e| {
        DepthError::InferenceFailed(format!(
            "invoke('default') failed: {}",
            err_display(&e)
        ))
    })?;

    let (raw, shape) = take_f32_by_name(&outputs, OUTPUT_TENSOR_NAME)?;
    let (out_h, out_w) = interpret_depth_shape(&shape)?;

    let scaled = match requested_scale {
        DepthScale::Normalized => normalize_to_unit(&raw),
        DepthScale::Meters | DepthScale::Raw => raw,
    };

    // Row-major f32 LE bytes.
    let mut data = Vec::with_capacity(scaled.len() * 4);
    for v in &scaled {
        data.extend_from_slice(&v.to_le_bytes());
    }
    Ok(DepthField {
        data,
        width: out_w,
        height: out_h,
        scale: requested_scale,
    })
}

/// Read `[1, 3, H, W]` from the graph schema and return H (assumes
/// square input).  Rounds down to the nearest `PATCH_MULTIPLE`
/// multiple; falls back to `DEFAULT_TARGET_SIZE` on any of:
///   - no schema
///   - graph doesn't declare `INPUT_TENSOR_NAME`
///   - rank != 4
///   - trailing axes symbolic or non-square
fn discover_target_size(model: &inf::Model) -> u32 {
    let Some(schema) = model.schema("default".into()) else {
        return DEFAULT_TARGET_SIZE;
    };
    let Some(input) = schema.inputs.iter().find(|s| s.name == INPUT_TENSOR_NAME)
    else {
        return DEFAULT_TARGET_SIZE;
    };
    if input.shape.len() != 4 {
        return DEFAULT_TARGET_SIZE;
    }
    let n = match (&input.shape[2], &input.shape[3]) {
        (Dim::Fixed(h), Dim::Fixed(w)) if h == w => *h,
        _ => DEFAULT_TARGET_SIZE,
    };
    (n / PATCH_MULTIPLE) * PATCH_MULTIPLE
}

fn interpret_depth_shape(shape: &[u32]) -> Result<(u32, u32), DepthError> {
    // Depth-Anything: `[N, H, W]` or `[N, 1, H, W]`.
    match shape.len() {
        3 => Ok((shape[1], shape[2])),
        4 if shape[1] == 1 => Ok((shape[2], shape[3])),
        _ => Err(DepthError::InferenceFailed(format!(
            "unexpected depth output shape {shape:?}"
        ))),
    }
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, DepthError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        DepthError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage {
        width,
        height,
        rgb: rgb.into_raw(),
    })
}

/// Bilinear resize.  Returns (`resized_rgb`, `target_width`,
/// `target_height`).  In-crate implementation kept minimal — the
/// composed guest doesn't link the `image` crate's resize module,
/// which pulls in extra dependencies.
fn resize_bilinear(
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Result<(Vec<u8>, u32, u32), DepthError> {
    if target_w == 0 || target_h == 0 {
        return Err(DepthError::InvalidInput(format!(
            "target size zero: {target_w}x{target_h}"
        )));
    }
    let src_wf = src_w as f32;
    let src_hf = src_h as f32;
    let scale_x = src_wf / target_w as f32;
    let scale_y = src_hf / target_h as f32;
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
    let mut out = Vec::with_capacity(3 * n);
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
    for plane in planes {
        out.extend(plane);
    }
    out
}

fn normalize_to_unit(raw: &[f32]) -> Vec<f32> {
    let (min, max) = raw.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |acc, v| {
        (acc.0.min(*v), acc.1.max(*v))
    });
    let range = max - min;
    if range <= 0.0 {
        return vec![0.0; raw.len()];
    }
    raw.iter().map(|v| (v - min) / range).collect()
}

fn take_f32_by_name(
    outputs: &[NamedTensor],
    name: &str,
) -> Result<(Vec<f32>, Vec<u32>), DepthError> {
    let nt = outputs.iter().find(|o| o.name == name).ok_or_else(|| {
        DepthError::InferenceFailed(format!("missing output tensor: {name}"))
    })?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(DepthError::InferenceFailed(format!(
                "output {name} has non-f32 data: {other:?}"
            )));
        }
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
