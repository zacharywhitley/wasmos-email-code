// RAFT-family optical-flow semantic guest.  Exports
// `tegmentum:ai/flow` and imports `tegmentum:ai/inference`.
//
// Pipeline:
//   1. decode both frames to RGB8 (in-crate `image` codec)
//   2. verify matching source dimensions (WIT contract requires it —
//      mismatch → `dimension-mismatch`)
//   3. bilinear resize each to the model's input size (default
//      384x512 for RAFT-Small, whatever the graph schema says
//      otherwise) — dims must be multiples of 8 (RAFT feature-
//      map stride)
//   4. normalise to [0, 1] + CHW pack for each frame
//   5. run graph with `image1` + `image2`
//   6. lift `[N, 2, H, W]` flow, rescale the vectors so they
//      correspond to the ORIGINAL frame dimensions (RAFT outputs
//      pixels in the model resolution), interleave as
//      row-major (dx, dy) f32 LE and hand back

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "flow-estimate",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::flow::{
    EstimateOptions, FlowError, FlowField, Guest, Image, ImageFormat,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "raft";
const INPUT_TENSOR_A: &str = "image1";
const INPUT_TENSOR_B: &str = "image2";
const OUTPUT_TENSOR_NAME: &str = "flow";
const DEFAULT_TARGET_H: u32 = 384;
const DEFAULT_TARGET_W: u32 = 512;

/// Pick input tensor names.  Prefers the convention
/// `("image1", "image2")`, falls back to the schema's declared
/// first two inputs (common for RAFT exports named `0`/`1` or
/// `input.*`/`onnx::Concat_*`).
fn pick_input_names(model: &inf::Model) -> (String, String) {
    if let Some(schema) = model.schema("default".into()) {
        let has_a = schema.inputs.iter().any(|s| s.name == INPUT_TENSOR_A);
        let has_b = schema.inputs.iter().any(|s| s.name == INPUT_TENSOR_B);
        if has_a && has_b {
            return (INPUT_TENSOR_A.into(), INPUT_TENSOR_B.into());
        }
        if schema.inputs.len() >= 2 {
            return (schema.inputs[0].name.clone(), schema.inputs[1].name.clone());
        }
    }
    (INPUT_TENSOR_A.into(), INPUT_TENSOR_B.into())
}

// RAFT feature-map stride — target dims must be multiples of 8.
const STRIDE_MULTIPLE: u32 = 8;

impl Guest for Component {
    fn estimate(
        frame_a: Image,
        frame_b: Image,
        _options: Option<EstimateOptions>,
    ) -> Result<FlowField, FlowError> {
        estimate_impl(&frame_a, &frame_b)
    }
}

fn estimate_impl(a: &Image, b: &Image) -> Result<FlowField, FlowError> {
    if a.data.is_empty() || b.data.is_empty() {
        return Err(FlowError::InvalidInput("frame bytes empty".into()));
    }
    let da = decode_rgb(&a.data, a.format).map_err(FlowError::InvalidInput)?;
    let db = decode_rgb(&b.data, b.format).map_err(FlowError::InvalidInput)?;

    if da.width != db.width || da.height != db.height {
        return Err(FlowError::DimensionMismatch(format!(
            "frame-a is {}x{} but frame-b is {}x{}; the two must match",
            da.width, da.height, db.width, db.height
        )));
    }
    if da.width == 0 || da.height == 0 {
        return Err(FlowError::InvalidInput(format!(
            "decoded frames have zero dim: {}x{}",
            da.width, da.height
        )));
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        FlowError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;
    let (target_h, target_w) = discover_target(&model);

    let (ra, _, _) = resize_bilinear(&da.rgb, da.width, da.height, target_w, target_h)
        .map_err(FlowError::InvalidInput)?;
    let (rb, _, _) = resize_bilinear(&db.rgb, db.width, db.height, target_w, target_h)
        .map_err(FlowError::InvalidInput)?;
    let chw_a = normalise_to_chw(&ra, target_w, target_h);
    let chw_b = normalise_to_chw(&rb, target_w, target_h);

    let (name_a, name_b) = pick_input_names(&model);
    let inputs = vec![
        NamedTensor {
            name: name_a,
            value: Tensor {
                shape: vec![1, 3, target_h, target_w],
                data: TensorData::Float32(chw_a),
            },
        },
        NamedTensor {
            name: name_b,
            value: Tensor {
                shape: vec![1, 3, target_h, target_w],
                data: TensorData::Float32(chw_b),
            },
        },
    ];
    let outputs = inf::invoke(&model, "default", &inputs).map_err(|e| {
        FlowError::InferenceFailed(format!(
            "invoke('default') failed: {}",
            err_display(&e)
        ))
    })?;

    let (raw, shape) = take_f32_by_name(&outputs, OUTPUT_TENSOR_NAME)?;
    let (out_h, out_w) = interpret_flow_shape(&shape)?;

    // RAFT emits [N, 2, H, W].  Rescale the flow vectors from
    // model resolution → source resolution and interleave (dx, dy).
    let scale_x = da.width as f32 / out_w as f32;
    let scale_y = da.height as f32 / out_h as f32;
    let n = (out_w * out_h) as usize;
    let mut data = Vec::with_capacity(n * 8);
    let plane_dx = &raw[0..n];
    let plane_dy = &raw[n..n * 2];
    for i in 0..n {
        let dx = plane_dx[i] * scale_x;
        let dy = plane_dy[i] * scale_y;
        data.extend_from_slice(&dx.to_le_bytes());
        data.extend_from_slice(&dy.to_le_bytes());
    }
    Ok(FlowField {
        data,
        width: da.width,
        height: da.height,
    })
}

/// Read `[N, 3, H, W]` from the graph schema (using image1's slot).
/// Returns `(target_h, target_w)`, both rounded down to the nearest
/// `STRIDE_MULTIPLE`.  Falls back to
/// `(DEFAULT_TARGET_H, DEFAULT_TARGET_W)` when the schema doesn't
/// pin fixed dims.
fn discover_target(model: &inf::Model) -> (u32, u32) {
    let Some(schema) = model.schema("default".into()) else {
        return (DEFAULT_TARGET_H, DEFAULT_TARGET_W);
    };
    let input = schema
        .inputs
        .iter()
        .find(|s| s.name == INPUT_TENSOR_A)
        .or_else(|| schema.inputs.first());
    let Some(input) = input else {
        return (DEFAULT_TARGET_H, DEFAULT_TARGET_W);
    };
    if input.shape.len() != 4 {
        return (DEFAULT_TARGET_H, DEFAULT_TARGET_W);
    }
    let (h, w) = match (&input.shape[2], &input.shape[3]) {
        (Dim::Fixed(h), Dim::Fixed(w)) => (*h, *w),
        _ => (DEFAULT_TARGET_H, DEFAULT_TARGET_W),
    };
    (
        (h / STRIDE_MULTIPLE) * STRIDE_MULTIPLE,
        (w / STRIDE_MULTIPLE) * STRIDE_MULTIPLE,
    )
}

fn interpret_flow_shape(shape: &[u32]) -> Result<(u32, u32), FlowError> {
    // RAFT: `[N, 2, H, W]`.
    if shape.len() == 4 && shape[1] == 2 {
        Ok((shape[2], shape[3]))
    } else {
        Err(FlowError::InferenceFailed(format!(
            "unexpected flow output shape {shape:?}; expected [N, 2, H, W]"
        )))
    }
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, String> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum)
        .map_err(|e| format!("{format_enum:?} decode failed: {e}"))?;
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
) -> Result<(Vec<u8>, u32, u32), String> {
    if target_w == 0 || target_h == 0 {
        return Err(format!("target size zero: {target_w}x{target_h}"));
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

/// RAFT normalises input to the [0, 1] range only — no per-channel
/// mean/std subtraction (the network learns its own).  CHW pack.
fn normalise_to_chw(rgb: &[u8], width: u32, height: u32) -> Vec<f32> {
    let n = (width * height) as usize;
    let mut out = Vec::with_capacity(3 * n);
    let mut planes: [Vec<f32>; 3] = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for i in 0..n {
        planes[0].push(rgb[i * 3] as f32 / 255.0);
        planes[1].push(rgb[i * 3 + 1] as f32 / 255.0);
        planes[2].push(rgb[i * 3 + 2] as f32 / 255.0);
    }
    for plane in planes {
        out.extend(plane);
    }
    out
}

fn take_f32_by_name(
    outputs: &[NamedTensor],
    name: &str,
) -> Result<(Vec<f32>, Vec<u32>), FlowError> {
    let nt = outputs.iter().find(|o| o.name == name).ok_or_else(|| {
        FlowError::InferenceFailed(format!("missing output tensor: {name}"))
    })?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(FlowError::InferenceFailed(format!(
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
