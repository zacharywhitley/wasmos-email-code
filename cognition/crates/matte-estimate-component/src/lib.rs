// BRIA RMBG / MODNet-family image-matting semantic guest.
// Exports `tegmentum:ai/matte` and imports `tegmentum:ai/inference`.
//
// Pipeline (mirrors depth-estimate-component's structure):
//   1. decode encoded image bytes to RGB8 (in-crate `image` codec)
//   2. resize to model input size (1024×1024 for RMBG-1.4; discovered
//      off the graph schema when non-default)
//   3. normalise (ImageNet mean/std) + CHW pack
//   4. `inf::load(MODEL_NAME)` → `inf::invoke("default", ...)`
//   5. lift output f32 tensor (single-channel sigmoid probability),
//      resize back to source dims via bilinear interpolation
//   6. compose output as RGBA (soft alpha) or hard-masked
//   7. optionally composite over a solid background colour and
//      return as RGBA with alpha = 255

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "matte-estimate",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::matte::{
    ExtractOptions, Guest, Image, ImageFormat, MatteError, MatteImage,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

// Reference model family: BRIA RMBG-1.4.  Declares `(1, 3, 1024, 1024)`
// pixel input, `(1, 1, 1024, 1024)` sigmoid output.  The discovery
// routine reads actual sizes off the graph schema; falls back to
// 1024 when the schema is symbolic or missing.
const MODEL_NAME: &str = "rmbg";
const INPUT_TENSOR_NAME: &str = "pixel_values";
const OUTPUT_TENSOR_NAME: &str = "alphas";
const DEFAULT_TARGET_SIZE: u32 = 1024;

// ImageNet normalisation (RMBG-1.4 was trained with the DIS pretrain
// which uses ImageNet statistics).
const MEAN_R: f32 = 0.485;
const MEAN_G: f32 = 0.456;
const MEAN_B: f32 = 0.406;
const STD_R: f32 = 0.229;
const STD_G: f32 = 0.224;
const STD_B: f32 = 0.225;

impl Guest for Component {
    fn extract_foreground(
        image: Image,
        options: Option<ExtractOptions>,
    ) -> Result<MatteImage, MatteError> {
        extract_impl(&image, options.as_ref())
    }
}

fn extract_impl(image: &Image, options: Option<&ExtractOptions>) -> Result<MatteImage, MatteError> {
    if image.data.is_empty() {
        return Err(MatteError::InvalidInput("image bytes empty".into()));
    }
    let background_rgb = options.and_then(|o| o.background_rgb);
    let hard_mask = options.and_then(|o| o.hard_mask).unwrap_or(false);

    let decoded = decode_rgb(&image.data, image.format)?;
    if decoded.width == 0 || decoded.height == 0 {
        return Err(MatteError::InvalidInput(format!(
            "decoded image has zero dim: {}x{}",
            decoded.width, decoded.height
        )));
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        MatteError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;
    let target = discover_target_size(&model);
    let (resized, target_w, target_h) =
        resize_bilinear_u8(&decoded.rgb, decoded.width, decoded.height, target, target)?;
    let chw = normalise_to_chw(&resized, target_w, target_h);

    let input_tensor = NamedTensor {
        name: INPUT_TENSOR_NAME.into(),
        value: Tensor {
            shape: vec![1, 3, target_h, target_w],
            data: TensorData::Float32(chw),
        },
    };

    let outputs = inf::invoke(&model, "default", &[input_tensor]).map_err(|e| {
        MatteError::InferenceFailed(format!(
            "invoke('default') failed: {}",
            err_display(&e)
        ))
    })?;

    let (raw, shape) = take_f32_output(&outputs, OUTPUT_TENSOR_NAME)?;
    let (out_h, out_w) = interpret_mask_shape(&shape)?;

    // Resize the probability mask back to the source resolution via
    // bilinear interpolation.  Then compose with the source RGB.
    let mask_source = resize_bilinear_f32(&raw, out_w, out_h, decoded.width, decoded.height);
    let rgba = composite(&decoded.rgb, &mask_source, decoded.width, decoded.height, background_rgb, hard_mask);

    Ok(MatteImage {
        data: rgba,
        width: decoded.width,
        height: decoded.height,
    })
}

fn discover_target_size(model: &inf::Model) -> u32 {
    let Some(schema) = model.schema("default".into()) else {
        return DEFAULT_TARGET_SIZE;
    };
    let Some(input) = schema.inputs.iter().find(|s| s.name == INPUT_TENSOR_NAME) else {
        return DEFAULT_TARGET_SIZE;
    };
    if input.shape.len() != 4 {
        return DEFAULT_TARGET_SIZE;
    }
    match (&input.shape[2], &input.shape[3]) {
        (Dim::Fixed(h), Dim::Fixed(w)) if h == w => *h,
        _ => DEFAULT_TARGET_SIZE,
    }
}

fn interpret_mask_shape(shape: &[u32]) -> Result<(u32, u32), MatteError> {
    // RMBG-1.4: `[N, 1, H, W]`.
    // Some exports flatten to `[N, H, W]`.
    match shape.len() {
        3 => Ok((shape[1], shape[2])),
        4 if shape[1] == 1 => Ok((shape[2], shape[3])),
        _ => Err(MatteError::InferenceFailed(format!(
            "unexpected matte output shape {shape:?}"
        ))),
    }
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, MatteError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        MatteError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage {
        width,
        height,
        rgb: rgb.into_raw(),
    })
}

fn resize_bilinear_u8(
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Result<(Vec<u8>, u32, u32), MatteError> {
    if target_w == 0 || target_h == 0 {
        return Err(MatteError::InvalidInput(format!(
            "target size zero: {target_w}x{target_h}"
        )));
    }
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

fn resize_bilinear_f32(
    src: &[f32],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Vec<f32> {
    let scale_x = src_w as f32 / target_w as f32;
    let scale_y = src_h as f32 / target_h as f32;
    let mut out = vec![0f32; (target_w * target_h) as usize];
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
            let a = src[(sy0 * src_w + sx0) as usize];
            let b = src[(sy0 * src_w + sx1) as usize];
            let c = src[(sy1 * src_w + sx0) as usize];
            let d = src[(sy1 * src_w + sx1) as usize];
            let top = a * (1.0 - tx) + b * tx;
            let bot = c * (1.0 - tx) + d * tx;
            out[(y * target_w + x) as usize] = top * (1.0 - ty) + bot * ty;
        }
    }
    out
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

fn composite(
    rgb: &[u8],
    mask: &[f32],
    width: u32,
    height: u32,
    background: Option<(u8, u8, u8)>,
    hard_mask: bool,
) -> Vec<u8> {
    let n = (width * height) as usize;
    let mut out = Vec::with_capacity(n * 4);
    for i in 0..n {
        let r = rgb[i * 3];
        let g = rgb[i * 3 + 1];
        let b = rgb[i * 3 + 2];
        let mut a = mask[i].clamp(0.0, 1.0);
        if hard_mask {
            a = if a >= 0.5 { 1.0 } else { 0.0 };
        }
        if let Some((br, bg, bb)) = background {
            let r_c = (r as f32 * a + br as f32 * (1.0 - a)).round() as u8;
            let g_c = (g as f32 * a + bg as f32 * (1.0 - a)).round() as u8;
            let b_c = (b as f32 * a + bb as f32 * (1.0 - a)).round() as u8;
            out.extend_from_slice(&[r_c, g_c, b_c, 255]);
        } else {
            let a_u8 = (a * 255.0).round() as u8;
            out.extend_from_slice(&[r, g, b, a_u8]);
        }
    }
    out
}

fn take_f32_output(outputs: &[NamedTensor], expected: &str) -> Result<(Vec<f32>, Vec<u32>), MatteError> {
    // Try exact match first.  Fall back to the first f32 output if
    // the model names the alpha head differently (RMBG-1.4 variants
    // differ: `alphas` on the HF repackage, `output` on the original).
    let nt = outputs
        .iter()
        .find(|o| o.name == expected)
        .or_else(|| outputs.iter().find(|o| matches!(o.value.data, TensorData::Float32(_))))
        .ok_or_else(|| MatteError::InferenceFailed(format!("no f32 output tensor (looked for '{expected}')")))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(MatteError::InferenceFailed(format!(
                "output {} has non-f32 data: {other:?}",
                nt.name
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
