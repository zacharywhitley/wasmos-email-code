// Image colorization semantic guest (T1).
// Exports `tegmentum:ai/colorize` and imports `tegmentum:ai/inference`.
//
// Pipeline (DDColor-shaped):
//   1. decode encoded image → RGB8
//   2. convert to Lab, keep L channel at source resolution
//   3. resize L to 256×256 → f32 CHW
//   4. inf::invoke → AB chroma output (2 × 256 × 256)
//   5. resize AB back to source dims via bilinear interpolation
//   6. recompose Lab (L_src, A_up, B_up) → RGB
//   7. optionally blend with original grayscale by `saturation`

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "colorizer",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::colorize::{
    ColorizeError, ColorizeOptions, ColorizedImage, Guest, Image, ImageFormat,
};
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "ddcolor";
const INPUT_TENSOR: &str = "l";
const OUTPUT_TENSOR: &str = "ab";
const TARGET_SIZE: u32 = 256;

impl Guest for Component {
    fn colorize(
        input: Image,
        options: Option<ColorizeOptions>,
    ) -> Result<ColorizedImage, ColorizeError> {
        colorize_impl(&input, options.as_ref())
    }
}

fn colorize_impl(
    input: &Image,
    options: Option<&ColorizeOptions>,
) -> Result<ColorizedImage, ColorizeError> {
    if input.data.is_empty() {
        return Err(ColorizeError::InvalidInput("image bytes empty".into()));
    }
    let saturation = options.and_then(|o| o.saturation).unwrap_or(1.0).clamp(0.0, 1.0);

    let decoded = decode_rgb(&input.data, input.format)?;
    // Convert to Lab, retain full-resolution L.
    let (l_full, _, _) = rgb_to_lab(&decoded.rgb, decoded.width, decoded.height);

    // Downsample L to 256×256, pack as (1, 1, 256, 256) f32.
    let (l_small, _, _) =
        resize_bilinear_f32(&l_full, decoded.width, decoded.height, TARGET_SIZE, TARGET_SIZE);
    // Normalize L to [-1, 1] (common DDColor convention).
    let l_norm: Vec<f32> = l_small.iter().map(|v| v / 50.0 - 1.0).collect();

    let model = inf::load(MODEL_NAME).map_err(|e| {
        ColorizeError::InferenceFailed(format!("load({MODEL_NAME}): {}", err_display(&e)))
    })?;
    let in_tensor = NamedTensor {
        name: INPUT_TENSOR.into(),
        value: Tensor {
            shape: vec![1, 1, TARGET_SIZE, TARGET_SIZE],
            data: TensorData::Float32(l_norm),
        },
    };
    let outputs = inf::invoke(&model, "default", &[in_tensor]).map_err(|e| {
        ColorizeError::InferenceFailed(format!("invoke: {}", err_display(&e)))
    })?;
    let (ab_flat, shape) = take_f32(&outputs, OUTPUT_TENSOR)?;
    // AB output: (1, 2, 256, 256), scaled by 110 or 128 depending on
    // model variant.  Interpret as two planes.
    let (ah, aw) = match shape.len() {
        4 if shape[1] == 2 => (shape[2], shape[3]),
        3 if shape[0] == 2 => (shape[1], shape[2]),
        _ => return Err(ColorizeError::InferenceFailed(format!(
            "unexpected AB shape {shape:?}"
        ))),
    };
    let plane = (ah * aw) as usize;
    let a_small: Vec<f32> = ab_flat[0..plane].iter().map(|v| v * 128.0).collect();
    let b_small: Vec<f32> = ab_flat[plane..2 * plane].iter().map(|v| v * 128.0).collect();

    // Upsample AB back to source dims.
    let (a_full, _, _) = resize_bilinear_f32(&a_small, aw, ah, decoded.width, decoded.height);
    let (b_full, _, _) = resize_bilinear_f32(&b_small, aw, ah, decoded.width, decoded.height);

    // Lab → RGB with saturation blend.
    let mut rgb = lab_to_rgb(&l_full, &a_full, &b_full, decoded.width, decoded.height);
    if saturation < 1.0 {
        for i in 0..(decoded.width * decoded.height) as usize {
            let l = l_full[i] / 100.0 * 255.0;
            let g = l.clamp(0.0, 255.0) as u8;
            rgb[i * 3] = ((rgb[i * 3] as f32) * saturation + (g as f32) * (1.0 - saturation)) as u8;
            rgb[i * 3 + 1] = ((rgb[i * 3 + 1] as f32) * saturation + (g as f32) * (1.0 - saturation)) as u8;
            rgb[i * 3 + 2] = ((rgb[i * 3 + 2] as f32) * saturation + (g as f32) * (1.0 - saturation)) as u8;
        }
    }

    Ok(ColorizedImage {
        data: rgb,
        width: decoded.width,
        height: decoded.height,
    })
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, ColorizeError> {
    let fmt = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, fmt).map_err(|e| {
        ColorizeError::InvalidInput(format!("{fmt:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage { width, height, rgb: rgb.into_raw() })
}

/// Convert sRGB → CIE Lab.  Standard reference illuminant D65.
/// Returns (L[0,100], A, B) as three parallel f32 planes.
fn rgb_to_lab(rgb: &[u8], w: u32, h: u32) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let n = (w * h) as usize;
    let mut l = Vec::with_capacity(n);
    let mut a = Vec::with_capacity(n);
    let mut b = Vec::with_capacity(n);
    for i in 0..n {
        let (lr, ag, bb) = srgb_to_lab(
            rgb[i * 3] as f32 / 255.0,
            rgb[i * 3 + 1] as f32 / 255.0,
            rgb[i * 3 + 2] as f32 / 255.0,
        );
        l.push(lr);
        a.push(ag);
        b.push(bb);
    }
    (l, a, b)
}

fn srgb_to_lab(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    // sRGB → linear.
    let f = |v: f32| if v > 0.04045 { ((v + 0.055) / 1.055).powf(2.4) } else { v / 12.92 };
    let r = f(r); let g = f(g); let b = f(b);
    // Linear → XYZ (D65).
    let x = r * 0.4124564 + g * 0.3575761 + b * 0.1804375;
    let y = r * 0.2126729 + g * 0.7151522 + b * 0.0721750;
    let z = r * 0.0193339 + g * 0.1191920 + b * 0.9503041;
    // XYZ → Lab.
    let xr = x / 0.95047;
    let yr = y / 1.00000;
    let zr = z / 1.08883;
    let f = |t: f32| if t > 0.008856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 };
    let fx = f(xr); let fy = f(yr); let fz = f(zr);
    let l = 116.0 * fy - 16.0;
    let a = 500.0 * (fx - fy);
    let bl = 200.0 * (fy - fz);
    (l, a, bl)
}

fn lab_to_rgb(l_src: &[f32], a_src: &[f32], b_src: &[f32], w: u32, h: u32) -> Vec<u8> {
    let n = (w * h) as usize;
    let mut out = Vec::with_capacity(n * 3);
    for i in 0..n {
        let l = l_src[i];
        let a = a_src[i];
        let b = b_src[i];
        let fy = (l + 16.0) / 116.0;
        let fx = a / 500.0 + fy;
        let fz = fy - b / 200.0;
        let finv = |t: f32| if t * t * t > 0.008856 { t * t * t } else { (t - 16.0 / 116.0) / 7.787 };
        let xr = finv(fx);
        let yr = finv(fy);
        let zr = finv(fz);
        let x = xr * 0.95047;
        let y = yr * 1.00000;
        let z = zr * 1.08883;
        let r =  3.2404542 * x - 1.5371385 * y - 0.4985314 * z;
        let g = -0.9692660 * x + 1.8760108 * y + 0.0415560 * z;
        let bl =  0.0556434 * x - 0.2040259 * y + 1.0572252 * z;
        let f = |v: f32| if v > 0.0031308 { 1.055 * v.powf(1.0 / 2.4) - 0.055 } else { 12.92 * v };
        let r = (f(r).clamp(0.0, 1.0) * 255.0) as u8;
        let g = (f(g).clamp(0.0, 1.0) * 255.0) as u8;
        let b = (f(bl).clamp(0.0, 1.0) * 255.0) as u8;
        out.push(r); out.push(g); out.push(b);
    }
    out
}

fn resize_bilinear_f32(src: &[f32], sw: u32, sh: u32, tw: u32, th: u32) -> (Vec<f32>, u32, u32) {
    let sx = sw as f32 / tw as f32;
    let sy = sh as f32 / th as f32;
    let mut out = vec![0f32; (tw * th) as usize];
    for y in 0..th {
        let fy = ((y as f32 + 0.5) * sy - 0.5).max(0.0).min(sh as f32 - 1.0);
        let y0 = fy as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = fy - y0 as f32;
        for x in 0..tw {
            let fx = ((x as f32 + 0.5) * sx - 0.5).max(0.0).min(sw as f32 - 1.0);
            let x0 = fx as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let tx = fx - x0 as f32;
            let a = src[(y0 * sw + x0) as usize];
            let b = src[(y0 * sw + x1) as usize];
            let c = src[(y1 * sw + x0) as usize];
            let d = src[(y1 * sw + x1) as usize];
            out[(y * tw + x) as usize] = a * (1.0 - tx) * (1.0 - ty)
                + b * tx * (1.0 - ty) + c * (1.0 - tx) * ty + d * tx * ty;
        }
    }
    (out, tw, th)
}

fn take_f32(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), ColorizeError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .or_else(|| outputs.iter().find(|o| matches!(o.value.data, TensorData::Float32(_))))
        .ok_or_else(|| ColorizeError::InferenceFailed(format!("output not found: {name}")))?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => return Err(ColorizeError::InferenceFailed(format!("non-f32: {other:?}"))),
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
