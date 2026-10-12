// SwinIR / Real-ESRGAN / Swin2SR super-resolution semantic guest.
// Exports `tegmentum:ai/upscale` and imports `tegmentum:ai/inference`.
//
// Pipeline:
//   1. decode encoded image bytes to RGB8
//   2. tile source into `(tile_size + 2*overlap)` patches
//   3. forward each tile → upscaled output at (tile*scale) resolution
//   4. feather-blend overlapping regions in the destination buffer
//   5. return the composited RGB8 image at upscaled resolution

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "upscaler",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::upscale::{
    Guest, Image, ImageFormat, UpscaleError, UpscaleOptions, UpscaledImage,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "upscale";
const GRAPH_NAME: &str = "default";
const INPUT_TENSOR_NAME: &str = "input";
const OUTPUT_TENSOR_NAME: &str = "output";

// Defaults picked for SwinIR classical-sr: 64-px tiles, 8-px overlap,
// 2× scale.  Overridable via options.
const DEFAULT_TILE_SIZE: u32 = 64;
const DEFAULT_OVERLAP: u32 = 8;
const DEFAULT_SCALE: u32 = 2;

impl Guest for Component {
    fn upscale(
        image: Image,
        options: Option<UpscaleOptions>,
    ) -> Result<UpscaledImage, UpscaleError> {
        upscale_impl(&image, options.as_ref())
    }
}

fn upscale_impl(
    image: &Image,
    options: Option<&UpscaleOptions>,
) -> Result<UpscaledImage, UpscaleError> {
    if image.data.is_empty() {
        return Err(UpscaleError::InvalidInput("image bytes empty".into()));
    }
    let decoded = decode_rgb(&image.data, image.format)?;
    if decoded.width == 0 || decoded.height == 0 {
        return Err(UpscaleError::InvalidInput(format!(
            "decoded image has zero dim: {}x{}",
            decoded.width, decoded.height
        )));
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        UpscaleError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;

    let scale = options
        .and_then(|o| o.scale)
        .map(|v| v as u32)
        .unwrap_or_else(|| discover_scale(&model).unwrap_or(DEFAULT_SCALE));
    let tile_size = options
        .and_then(|o| o.tile_size)
        .unwrap_or(DEFAULT_TILE_SIZE);
    let overlap = DEFAULT_OVERLAP;

    let out_w = decoded.width * scale;
    let out_h = decoded.height * scale;
    let mut out_buf: Vec<f32> = vec![0.0; (out_w * out_h * 3) as usize];
    let mut weight_buf: Vec<f32> = vec![0.0; (out_w * out_h) as usize];

    let step = tile_size.saturating_sub(2 * overlap).max(1);
    let mut y = 0;
    while y < decoded.height {
        let mut x = 0;
        while x < decoded.width {
            let x1 = (x + tile_size).min(decoded.width);
            let y1 = (y + tile_size).min(decoded.height);
            let x0 = x1.saturating_sub(tile_size);
            let y0 = y1.saturating_sub(tile_size);
            let tw = x1 - x0;
            let th = y1 - y0;
            let tile = crop(&decoded.rgb, decoded.width, x0, y0, tw, th);
            let chw = to_chw(&tile, tw, th);

            let input_tensor = NamedTensor {
                name: INPUT_TENSOR_NAME.into(),
                value: Tensor {
                    shape: vec![1, 3, th, tw],
                    data: TensorData::Float32(chw),
                },
            };
            let outputs = inf::invoke(&model, GRAPH_NAME, &[input_tensor]).map_err(|e| {
                UpscaleError::InferenceFailed(format!(
                    "invoke('{GRAPH_NAME}') failed: {}",
                    err_display(&e)
                ))
            })?;
            let (hwc_up, _shape) = take_f32_output(&outputs, OUTPUT_TENSOR_NAME)?;

            // Composite upscaled tile into out_buf with feathering.
            let dx0 = x0 * scale;
            let dy0 = y0 * scale;
            let dtw = tw * scale;
            let dth = th * scale;
            composite_tile(&hwc_up, dtw, dth, dx0, dy0, out_w, out_h, &mut out_buf, &mut weight_buf);

            if x1 == decoded.width { break; }
            x = (x + step).min(decoded.width - 1);
        }
        if y + tile_size >= decoded.height { break; }
        y = (y + step).min(decoded.height - 1);
    }

    // Normalize by accumulated weights, clamp, convert to u8.
    let mut out_rgb: Vec<u8> = Vec::with_capacity((out_w * out_h * 3) as usize);
    for i in 0..(out_w * out_h) as usize {
        let w = weight_buf[i].max(1e-6);
        let r = (out_buf[i * 3] / w).clamp(0.0, 1.0);
        let g = (out_buf[i * 3 + 1] / w).clamp(0.0, 1.0);
        let b = (out_buf[i * 3 + 2] / w).clamp(0.0, 1.0);
        out_rgb.push((r * 255.0).round() as u8);
        out_rgb.push((g * 255.0).round() as u8);
        out_rgb.push((b * 255.0).round() as u8);
    }
    Ok(UpscaledImage { data: out_rgb, width: out_w, height: out_h })
}

fn discover_scale(model: &inf::Model) -> Option<u32> {
    // Not every model declares a static shape; fall back to the default.
    // When the schema gives both input and output heights, scale is the
    // integer ratio.
    let schema = model.schema("default".into())?;
    let input = schema.inputs.iter().find(|s| s.name == INPUT_TENSOR_NAME)?;
    let output = schema.outputs.iter().find(|s| s.name == OUTPUT_TENSOR_NAME)?;
    if input.shape.len() != 4 || output.shape.len() != 4 {
        return None;
    }
    match (&input.shape[2], &output.shape[2]) {
        (Dim::Fixed(in_h), Dim::Fixed(out_h)) if *in_h > 0 && out_h % in_h == 0 => {
            Some(out_h / in_h)
        }
        _ => None,
    }
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, UpscaleError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        UpscaleError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage { width, height, rgb: rgb.into_raw() })
}

fn crop(rgb: &[u8], src_w: u32, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    for row in 0..h {
        let base = (((y + row) * src_w + x) * 3) as usize;
        out.extend_from_slice(&rgb[base..base + (w * 3) as usize]);
    }
    out
}

fn to_chw(rgb: &[u8], width: u32, height: u32) -> Vec<f32> {
    // SwinIR / Real-ESRGAN input in [0, 1] CHW float32.
    let n = (width * height) as usize;
    let mut out = vec![0f32; 3 * n];
    for i in 0..n {
        out[i] = rgb[i * 3] as f32 / 255.0;
        out[n + i] = rgb[i * 3 + 1] as f32 / 255.0;
        out[2 * n + i] = rgb[i * 3 + 2] as f32 / 255.0;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn composite_tile(
    hwc_up: &[f32],
    tw: u32,
    th: u32,
    dx0: u32,
    dy0: u32,
    out_w: u32,
    out_h: u32,
    out_buf: &mut [f32],
    weight_buf: &mut [f32],
) {
    // Hann-window feathering across tile edges.
    let plane = (tw * th) as usize;
    for y in 0..th {
        for x in 0..tw {
            let wx = feather(x as f32 / tw.max(1) as f32);
            let wy = feather(y as f32 / th.max(1) as f32);
            let w = wx * wy;
            let dx = dx0 + x;
            let dy = dy0 + y;
            if dx >= out_w || dy >= out_h { continue; }
            let dst = (dy * out_w + dx) as usize;
            // Model output is CHW [1, 3, H, W].
            let r = hwc_up[(y * tw + x) as usize];
            let g = hwc_up[plane + (y * tw + x) as usize];
            let b = hwc_up[2 * plane + (y * tw + x) as usize];
            out_buf[dst * 3] += r * w;
            out_buf[dst * 3 + 1] += g * w;
            out_buf[dst * 3 + 2] += b * w;
            weight_buf[dst] += w;
        }
    }
}

fn feather(u: f32) -> f32 {
    // Cosine-tapered window: 1 at the centre, 0.1 near the edges.
    let v = (u * std::f32::consts::PI).sin();
    (v * v).max(0.05)
}

fn take_f32_output(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), UpscaleError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .or_else(|| outputs.iter().find(|o| matches!(o.value.data, TensorData::Float32(_))))
        .ok_or_else(|| UpscaleError::InferenceFailed(format!("output tensor not found: {name}")))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(UpscaleError::InferenceFailed(format!(
                "output {name} has non-f32 data: {other:?}"
            )))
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
