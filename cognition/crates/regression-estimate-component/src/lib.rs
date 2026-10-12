// Scalar-regression semantic guest.  Exports
// `tegmentum:ai/scalar-regression`, imports `tegmentum:ai/inference`.
//
// Pipeline:
//   1. dispatch on the `input` variant.  `image` inputs run
//      through the standard classify-family preproc; `text`
//      inputs return `unsupported` (a follow-on
//      `text-regression-component` handles those alongside a
//      tokenizer plug).
//   2. decode image + resize + normalise + CHW pack
//   3. `inf::load(MODEL_NAME)` → `inf::invoke("default", ...)`
//   4. take the first output tensor's first f32 as the scalar
//   5. clamp against caller-supplied [`clamp-min`, `clamp-max`]
//   6. if the model publishes `low` + `high` output tensors,
//      wrap the pair as a `quantile-interval`

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "regression-estimate",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::scalar_regression::{
    EstimateOptions, Guest, ImageFormat, ImageInput, Input, QuantileInterval, RegressionError,
    ScalarEstimate,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "regression";
const INPUT_TENSOR_NAME: &str = "pixel_values";
const OUTPUT_TENSOR_NAME: &str = "score";
const LOW_TENSOR_NAME: &str = "low";
const HIGH_TENSOR_NAME: &str = "high";
const DEFAULT_TARGET_SIZE: u32 = 224;

const MEAN_R: f32 = 0.485;
const MEAN_G: f32 = 0.456;
const MEAN_B: f32 = 0.406;
const STD_R: f32 = 0.229;
const STD_G: f32 = 0.224;
const STD_B: f32 = 0.225;

// Quantile-level convention for models that ship `low` / `high`
// output tensors without publishing a level in the manifest.
// FairFace, NIMA, and most academic regression heads that pair a
// point estimate with bounds use the 90% (P10/P90) interval by
// default.
const DEFAULT_CONFIDENCE_LEVEL: f32 = 0.90;

impl Guest for Component {
    fn estimate(
        input: Input,
        options: Option<EstimateOptions>,
    ) -> Result<ScalarEstimate, RegressionError> {
        estimate_impl(input, options.as_ref())
    }
}

fn estimate_impl(
    input: Input,
    options: Option<&EstimateOptions>,
) -> Result<ScalarEstimate, RegressionError> {
    let image_input = match input {
        Input::Image(img) => img,
        Input::Text(_) => {
            return Err(RegressionError::Unsupported(
                "text-input regression requires a tokenizer plug; route through text-regression-component".into(),
            ));
        }
    };
    if image_input.data.is_empty() {
        return Err(RegressionError::InvalidInput("image bytes empty".into()));
    }

    let decoded = decode_rgb(&image_input.data, image_input.format)?;
    if decoded.width == 0 || decoded.height == 0 {
        return Err(RegressionError::InvalidInput(format!(
            "decoded image has zero dim: {}x{}",
            decoded.width, decoded.height
        )));
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        RegressionError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;
    let target = discover_target_size(&model);
    let (resized, tw, th) =
        resize_bilinear(&decoded.rgb, decoded.width, decoded.height, target, target)?;
    let chw = normalise_to_chw(&resized, tw, th);

    let input_tensor = NamedTensor {
        name: INPUT_TENSOR_NAME.into(),
        value: Tensor {
            shape: vec![1, 3, th, tw],
            data: TensorData::Float32(chw),
        },
    };

    let outputs = inf::invoke(&model, "default", &[input_tensor]).map_err(|e| {
        RegressionError::InferenceFailed(format!(
            "invoke('default') failed: {}",
            err_display(&e)
        ))
    })?;

    // Prefer a named `score` output; fall back to the first f32
    // tensor when the model wasn't authored with a canonical
    // name.
    let point = take_first_scalar(&outputs, OUTPUT_TENSOR_NAME)?;
    let clamp_min = options.and_then(|o| o.clamp_min);
    let clamp_max = options.and_then(|o| o.clamp_max);
    let point = clamp(point, clamp_min, clamp_max);

    let interval = extract_interval(&outputs, clamp_min, clamp_max);

    Ok(ScalarEstimate {
        value: point as f64,
        interval,
    })
}

fn clamp(v: f32, lo: Option<f32>, hi: Option<f32>) -> f32 {
    let mut out = v;
    if let Some(min) = lo {
        if out < min {
            out = min;
        }
    }
    if let Some(max) = hi {
        if out > max {
            out = max;
        }
    }
    out
}

fn extract_interval(
    outputs: &[NamedTensor],
    clamp_min: Option<f32>,
    clamp_max: Option<f32>,
) -> Option<QuantileInterval> {
    let low = find_scalar_by_name(outputs, LOW_TENSOR_NAME)?;
    let high = find_scalar_by_name(outputs, HIGH_TENSOR_NAME)?;
    let low = clamp(low, clamp_min, clamp_max);
    let high = clamp(high, clamp_min, clamp_max);
    Some(QuantileInterval {
        low,
        high,
        level: DEFAULT_CONFIDENCE_LEVEL,
    })
}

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
    match (&input.shape[2], &input.shape[3]) {
        (Dim::Fixed(h), Dim::Fixed(w)) if h == w => *h,
        _ => DEFAULT_TARGET_SIZE,
    }
}

fn take_first_scalar(
    outputs: &[NamedTensor],
    preferred: &str,
) -> Result<f32, RegressionError> {
    // Prefer `preferred` (`score` by convention); fall back to
    // any single-element f32 output.
    if let Some(v) = find_scalar_by_name(outputs, preferred) {
        return Ok(v);
    }
    for nt in outputs {
        if let TensorData::Float32(values) = &nt.value.data {
            if !values.is_empty() {
                return Ok(values[0]);
            }
        }
    }
    Err(RegressionError::InferenceFailed(
        "no f32 output tensor to lift as the point estimate".into(),
    ))
}

fn find_scalar_by_name(outputs: &[NamedTensor], name: &str) -> Option<f32> {
    let nt = outputs.iter().find(|o| o.name == name)?;
    match &nt.value.data {
        TensorData::Float32(v) if !v.is_empty() => Some(v[0]),
        _ => None,
    }
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, RegressionError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        RegressionError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage {
        width,
        height,
        rgb: rgb.into_raw(),
    })
}

fn resize_bilinear(
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Result<(Vec<u8>, u32, u32), RegressionError> {
    if target_w == 0 || target_h == 0 {
        return Err(RegressionError::InvalidInput(format!(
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

fn err_display(e: &InferenceError) -> String {
    match e {
        InferenceError::ModelNotFound(s) => format!("model-not-found: {s}"),
        InferenceError::UnknownGraph(s) => format!("unknown-graph: {s}"),
        InferenceError::InvalidInput(s) => format!("invalid-input: {s}"),
        InferenceError::ExecutionFailed(s) => format!("execution-failed: {s}"),
        InferenceError::Unsupported(s) => format!("unsupported: {s}"),
    }
}

// Silence unused-input warnings on the CHW dims when the guest
// isn't compiled — they're consumed by the caller of preproc.
#[allow(dead_code)]
fn _touch_image_input(_: &ImageInput) {}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_respects_both_bounds() {
        assert_eq!(clamp(5.0, Some(0.0), Some(10.0)), 5.0);
        assert_eq!(clamp(-1.0, Some(0.0), Some(10.0)), 0.0);
        assert_eq!(clamp(11.0, Some(0.0), Some(10.0)), 10.0);
        assert_eq!(clamp(5.0, None, None), 5.0);
        assert_eq!(clamp(5.0, Some(6.0), None), 6.0);
        assert_eq!(clamp(5.0, None, Some(4.0)), 4.0);
    }
}
