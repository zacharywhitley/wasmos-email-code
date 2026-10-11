// detect(): the semantic-component side of Milestone 10's YOLOv8n object
// detection workload. Every stage tagged "semantic" in
// docs/milestone-10-plan.md §3 runs in here. The tensor-shaped call
// (single-graph YOLOv8n invoke) crosses the tegmentum:ai/inference seam
// unchanged from Inflect. As of M10.6 the `image` Rust crate is bundled
// directly into this component (jpeg/png/webp features), so the
// temporary `tegmentum:vision/image-codec` WIT import is gone and
// image decoding is a plain in-crate function call — same arc as the
// M4 → M4.6 espeak-ng bundling for Inflect.
//
// Ancestral reference for the numerical pipeline is
// scratchpad/compute_reference.py — a plain Python-ORT implementation
// of the same recipe against bus.jpg. That script is the ground truth
// this component's e2e test tolerates against.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "detect",
        path: "../../wit",
        generate_all,
    });
}

pub mod labels;
pub mod postprocess;
pub mod preprocess;

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3) shape mirrored from crates/inflect-component/src/lib.rs.
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::vision::{
    BoundingBox, Detection, DetectionOptions, Guest, Image, ImageFormat, VisionError,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

// Defaults for detection-options — match the YOLOv8 CLI (`yolo predict
// conf=0.25 iou=0.7 max_det=300`) so a caller who copies flags from
// Ultralytics docs gets what they expect.
const DEFAULT_CONFIDENCE: f32 = 0.25;
const DEFAULT_IOU: f32 = 0.7;
const DEFAULT_MAX_DETECTIONS: u32 = 300;

// Milestone 10 hardcodes the model name, same shortcut Inflect took in
// M5. WasmOS's artifact-service story is the natural place for real
// model selection.
const MODEL_NAME: &str = "yolov8n";

// YOLOv8n's declared input name is `images`.  Its export ships
// `[1, 3, 640, 640]`; sibling YOLO variants may declare a different
// input size (yolov8s @ 640 too, tinier compressed exports @ 320).
// Slice 3 of the metadata surface reads the actual size off the
// graph's declared shape and threads it through `letterbox()` —
// see `discover_target_size` below.
const INPUT_TENSOR_NAME_YOLO: &str = "images";
const OUTPUT_TENSOR_NAME_YOLO: &str = "output0";

// RT-DETR (Optimum export via `onnx-community/rtdetr_r50vd_coco_o365`)
// declares `pixel_values` as its input and emits two outputs:
// `logits [1, 300, 80]` (raw class logits per query) + `pred_boxes
// [1, 300, 4]` (normalized cxcywh per query).  Post-processing is
// completely different from YOLO's `[1, 84, 8400]` layout — sigmoid +
// top-K over queries×classes rather than anchor-grid confidence×class
// multiplication + NMS.  Preprocessing also differs: RT-DETR's
// `RTDetrImageProcessor` uses direct bilinear resize to 640×640 (no
// letterbox) + rescale by 1/255 (no ImageNet normalise for the
// r50vd_coco_o365 checkpoint per its preprocessor_config.json).
const INPUT_TENSOR_NAME_RTDETR: &str = "pixel_values";
const OUTPUT_LOGITS_RTDETR: &str = "logits";
const OUTPUT_BOXES_RTDETR: &str = "pred_boxes";

/// Discriminate between the YOLO-family and RT-DETR-family execution
/// paths.  Chosen from the loaded model's declared input schema — see
/// `detect_model_kind`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ModelKind {
    /// YOLOv8-family: `images` input, `[1, C, N]` output; letterbox
    /// preprocessing; per-class NMS post-processing.
    Yolo,
    /// RT-DETR-family: `pixel_values` input, `logits`+`pred_boxes`
    /// outputs; direct-resize preprocessing; sigmoid + top-K
    /// post-processing.
    RtDetr,
}

impl Guest for Component {
    fn detect(
        image: Image,
        options: Option<DetectionOptions>,
    ) -> Result<Vec<Detection>, VisionError> {
        detect_impl(&image, options.as_ref())
    }
}

fn detect_impl(
    image: &Image,
    options: Option<&DetectionOptions>,
) -> Result<Vec<Detection>, VisionError> {
    let confidence = options
        .and_then(|o| o.confidence_threshold)
        .unwrap_or(DEFAULT_CONFIDENCE);
    let iou = options
        .and_then(|o| o.iou_threshold)
        .unwrap_or(DEFAULT_IOU);
    let max_detections = options
        .and_then(|o| o.max_detections)
        .unwrap_or(DEFAULT_MAX_DETECTIONS);

    if !(0.0..=1.0).contains(&confidence) {
        return Err(VisionError::Unsupported(format!(
            "confidence-threshold {confidence} outside [0.0, 1.0]"
        )));
    }
    if !(0.0..=1.0).contains(&iou) {
        return Err(VisionError::Unsupported(format!(
            "iou-threshold {iou} outside [0.0, 1.0]"
        )));
    }
    if image.data.is_empty() {
        return Err(VisionError::InvalidInput("image bytes empty".into()));
    }

    // Stage 2: decode encoded bytes into RGB HWC pixels. As of M10.6
    // this is an in-crate call to the `image` Rust crate — same
    // implementation the retired `image-codec-provider-image` used, now
    // bundled directly. See `decode_rgb` below.
    let decoded = decode_rgb(&image.data, image.format)?;

    if decoded.width == 0 || decoded.height == 0 {
        return Err(VisionError::InvalidInput(format!(
            "decoded image has zero dim: {}x{}",
            decoded.width, decoded.height
        )));
    }

    // Stage 3: load the model early so we can consult its declared
    // input shape before running preprocessing.  Same
    // `tegmentum:ai/inference` seam M5 introduced; nothing else about
    // the load path changed.
    let model = inf::load(MODEL_NAME).map_err(|e| {
        VisionError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;

    // Peek the declared schema to route between YOLO and RT-DETR
    // families.  Falls back to YOLO on unknown-schema for backward
    // compat with the M10 bundle shape.
    let model_kind = detect_model_kind(&model);

    // Stage 3b: discover the model's declared input size (slice 3 of
    // the metadata surface).  A yolov8n reference export declares
    // `[1, 3, 640, 640]`, so this comes back `640`; a compact 320-
    // export lands `320`; a fully-symbolic export falls back to the
    // reference default.  RT-DETR's Optimum export is fully symbolic,
    // so it lands `DEFAULT_TARGET_SIZE = 640` — matching the value
    // baked into the preprocessor_config.json this checkpoint ships.
    let target_size = discover_target_size(&model, model_kind);

    // labels.json is model-family metadata (COCO 80 for YOLOv8n; a
    // different vocabulary for a custom-trained model). Coming across
    // metadata() means the vocabulary travels with the model bundle
    // without the component hardcoding COCO.
    let labels_bytes = model.metadata("labels.json").ok_or_else(|| {
        VisionError::InferenceFailed(
            "model metadata 'labels.json' missing; expected a JSON array of class labels alongside the model".into(),
        )
    })?;
    let label_vocab = labels::parse_labels(&labels_bytes)
        .map_err(VisionError::InferenceFailed)?;

    match model_kind {
        ModelKind::Yolo => detect_impl_yolo(
            &model,
            &decoded,
            target_size,
            &label_vocab,
            confidence,
            iou,
            max_detections,
        ),
        ModelKind::RtDetr => detect_impl_rtdetr(
            &model,
            &decoded,
            target_size,
            &label_vocab,
            confidence,
            max_detections,
        ),
    }
}

fn detect_impl_yolo(
    model: &inf::Model,
    decoded: &DecodedImage,
    target_size: u32,
    label_vocab: &[String],
    confidence: f32,
    iou: f32,
    max_detections: u32,
) -> Result<Vec<Detection>, VisionError> {
    // Stages 4-6: letterbox + normalise + CHW at the discovered size.
    let (letterboxed, letterbox_info) = preprocess::letterbox(
        &decoded.rgb,
        decoded.width,
        decoded.height,
        target_size,
    )
    .map_err(VisionError::InvalidInput)?;
    let tensor_data = preprocess::normalise_to_chw(
        &letterboxed,
        letterbox_info.target_size,
        letterbox_info.target_size,
    )
    .map_err(VisionError::InvalidInput)?;

    let input_tensor = NamedTensor {
        name: INPUT_TENSOR_NAME_YOLO.into(),
        value: Tensor {
            shape: vec![1, 3, target_size, target_size],
            data: TensorData::Float32(tensor_data),
        },
    };

    let outputs = inf::invoke(model, "default", &[input_tensor]).map_err(|e| {
        VisionError::InferenceFailed(format!(
            "invoke('default') failed: {}",
            err_display(&e)
        ))
    })?;

    let (raw, raw_shape) = take_f32_by_name(&outputs, OUTPUT_TENSOR_NAME_YOLO)?;

    // YOLOv8n output is `[1, 84, 8400]`. rows = shape[1], cols = shape[2].
    if raw_shape.len() != 3 || raw_shape[0] != 1 {
        return Err(VisionError::InferenceFailed(format!(
            "unexpected output shape {raw_shape:?}; expected [1, C, N]"
        )));
    }
    let rows = raw_shape[1] as usize;
    let cols = raw_shape[2] as usize;
    if rows.saturating_sub(4) != label_vocab.len() {
        return Err(VisionError::InferenceFailed(format!(
            "labels/model mismatch: model has {} classes ({} - 4) but labels.json has {}",
            rows.saturating_sub(4),
            rows,
            label_vocab.len(),
        )));
    }

    // Stages 7–8: split + confidence-filter.
    let candidates = postprocess::split_and_filter(&raw, rows, cols, confidence)
        .map_err(VisionError::InferenceFailed)?;

    // Stage 9: per-class NMS.
    let kept = postprocess::non_max_suppression(candidates, iou);

    // Stage 10 + 11: coord-transform (undo letterbox) + label lookup.
    let mut finals: Vec<postprocess::FinalDetection> = Vec::with_capacity(kept.len());
    for d in kept {
        let f = postprocess::coord_transform(&d, &letterbox_info, label_vocab)
            .map_err(VisionError::InferenceFailed)?;
        finals.push(f);
    }

    // Stage 12: sort + cap.
    let capped = postprocess::cap_max(finals, max_detections);

    Ok(capped
        .into_iter()
        .map(|d| Detection {
            label: d.label,
            confidence: d.confidence,
            box_: BoundingBox {
                x: d.x,
                y: d.y,
                width: d.width,
                height: d.height,
            },
        })
        .collect())
}

fn detect_impl_rtdetr(
    model: &inf::Model,
    decoded: &DecodedImage,
    target_size: u32,
    label_vocab: &[String],
    confidence: f32,
    max_detections: u32,
) -> Result<Vec<Detection>, VisionError> {
    // RT-DETR preprocessing per RTDetrImageProcessor (do_resize=True to
    // 640×640 bilinear + do_rescale=True with rescale_factor=1/255;
    // do_normalize=False for the r50vd_coco_o365 checkpoint per its
    // preprocessor_config.json).  Direct stretch — no letterbox — since
    // the model consumes any input aspect ratio.
    let resized = preprocess::resize_bilinear_rgb(
        &decoded.rgb,
        decoded.width,
        decoded.height,
        target_size,
        target_size,
    );
    let tensor_data = preprocess::normalise_to_chw(&resized, target_size, target_size)
        .map_err(VisionError::InvalidInput)?;

    let input_tensor = NamedTensor {
        name: INPUT_TENSOR_NAME_RTDETR.into(),
        value: Tensor {
            shape: vec![1, 3, target_size, target_size],
            data: TensorData::Float32(tensor_data),
        },
    };

    let outputs = inf::invoke(model, "default", &[input_tensor]).map_err(|e| {
        VisionError::InferenceFailed(format!(
            "invoke('default') failed: {}",
            err_display(&e)
        ))
    })?;

    let (logits, logits_shape) = take_f32_by_name(&outputs, OUTPUT_LOGITS_RTDETR)?;
    let (boxes, boxes_shape) = take_f32_by_name(&outputs, OUTPUT_BOXES_RTDETR)?;

    // Expected shapes: logits [1, num_queries, num_classes];
    // pred_boxes [1, num_queries, 4].
    if logits_shape.len() != 3 || logits_shape[0] != 1 {
        return Err(VisionError::InferenceFailed(format!(
            "unexpected logits shape {logits_shape:?}; expected [1, Q, C]"
        )));
    }
    if boxes_shape.len() != 3 || boxes_shape[0] != 1 || boxes_shape[2] != 4 {
        return Err(VisionError::InferenceFailed(format!(
            "unexpected pred_boxes shape {boxes_shape:?}; expected [1, Q, 4]"
        )));
    }
    let num_queries = logits_shape[1] as usize;
    let num_classes = logits_shape[2] as usize;
    if boxes_shape[1] as usize != num_queries {
        return Err(VisionError::InferenceFailed(format!(
            "logits/pred_boxes query-count mismatch: {} vs {}",
            num_queries, boxes_shape[1],
        )));
    }
    if num_classes != label_vocab.len() {
        return Err(VisionError::InferenceFailed(format!(
            "labels/model class-count mismatch: model has {num_classes} classes but labels.json has {}",
            label_vocab.len(),
        )));
    }

    let finals = postprocess::rtdetr_decode(
        &logits,
        &boxes,
        num_queries,
        num_classes,
        decoded.width,
        decoded.height,
        label_vocab,
        confidence,
    )
    .map_err(VisionError::InferenceFailed)?;

    // Sort + cap.  RT-DETR is set-based (300 queries with learned
    // deduplication) so per-class NMS is unnecessary — the top-K
    // decode already yields the final detection list.
    let capped = postprocess::cap_max(finals, max_detections);

    Ok(capped
        .into_iter()
        .map(|d| Detection {
            label: d.label,
            confidence: d.confidence,
            box_: BoundingBox {
                x: d.x,
                y: d.y,
                width: d.width,
                height: d.height,
            },
        })
        .collect())
}

/// Read the model's declared input side length from its
/// `tegmentum:ai/inference.graph-schema`.  YOLO-family exports
/// declare pixel input as `[1, 3, H, W]` where `H == W`; return
/// that concrete size when both trailing axes are `Dim::Fixed(n)`
/// and equal.  Falls back to `preprocess::DEFAULT_TARGET_SIZE`
/// on any of:
///   - No schema published (older `host:onnx-runtime`, or the
///     bundle carries no `manifest.json` and slice 2's L1→L2
///     fallback isn't wired for the loaded provider).
///   - The graph doesn't declare `INPUT_TENSOR_NAME`.
///   - Rank isn't 4, or either trailing axis is symbolic.
///   - Trailing axes disagree (non-square target) — YOLO's letterbox
///     assumes a square canvas, so a rectangular declaration is
///     safer to reject and fall back to the reference default.
fn discover_target_size(model: &inf::Model, kind: ModelKind) -> u32 {
    let input_name = match kind {
        ModelKind::Yolo => INPUT_TENSOR_NAME_YOLO,
        ModelKind::RtDetr => INPUT_TENSOR_NAME_RTDETR,
    };
    let Some(schema) = model.schema("default".into()) else {
        return preprocess::DEFAULT_TARGET_SIZE;
    };
    let Some(input) = schema.inputs.iter().find(|s| s.name == input_name)
    else {
        return preprocess::DEFAULT_TARGET_SIZE;
    };
    if input.shape.len() != 4 {
        return preprocess::DEFAULT_TARGET_SIZE;
    }
    match (&input.shape[2], &input.shape[3]) {
        (Dim::Fixed(h), Dim::Fixed(w)) if h == w => *h,
        _ => preprocess::DEFAULT_TARGET_SIZE,
    }
}

/// Peek the declared input schema to decide which family the loaded
/// graph belongs to.  Falls back to `ModelKind::Yolo` when no schema is
/// published or neither of the two known input names is declared — the
/// original M10 behaviour and the safest default.
fn detect_model_kind(model: &inf::Model) -> ModelKind {
    let Some(schema) = model.schema("default".into()) else {
        return ModelKind::Yolo;
    };
    for input in &schema.inputs {
        if input.name == INPUT_TENSOR_NAME_RTDETR {
            return ModelKind::RtDetr;
        }
        if input.name == INPUT_TENSOR_NAME_YOLO {
            return ModelKind::Yolo;
        }
    }
    ModelKind::Yolo
}

/// Decoded pixels the way the detect pipeline consumes them: RGB8,
/// row-major, three bytes per pixel, no interleaved stride. Length is
/// `width * height * 3`. Same shape the retired
/// `tegmentum:vision/image-codec` seam used to return.
struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

/// Decode `data` in the declared format to RGB8. Maps `image` crate
/// failures to `VisionError` — malformed bytes become `invalid-input`,
/// unsupported containers become `unsupported-format`. Delegates to
/// `image::load_from_memory_with_format`, then `into_rgb8` to drop
/// alpha / demote 16-bit / demote CMYK.
///
/// Replaces the M10 `codec::decode(...)` call across the retired
/// `tegmentum:vision/image-codec` WIT import (M10.6). Behavioural
/// contract byte-identical to the retired
/// `image-codec-provider-image::decode_impl`.
fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, VisionError> {
    if data.is_empty() {
        return Err(VisionError::InvalidInput("image bytes empty".into()));
    }

    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };

    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        VisionError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
    })?;

    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage {
        width,
        height,
        rgb: rgb.into_raw(),
    })
}

/// Find a named-tensor by name, extract its f32 payload plus shape.
/// Identical shape to `inflect-component/src/lib.rs::take_f32_by_name`.
fn take_f32_by_name(
    outputs: &[NamedTensor],
    name: &str,
) -> Result<(Vec<f32>, Vec<u32>), VisionError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .ok_or_else(|| {
            VisionError::InferenceFailed(format!(
                "missing output tensor: {name}"
            ))
        })?;
    match &nt.value.data {
        TensorData::Float32(v) => Ok((v.clone(), nt.value.shape.clone())),
        other => Err(VisionError::InferenceFailed(format!(
            "output '{name}' has wrong dtype: {:?}",
            std::mem::discriminant(other)
        ))),
    }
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

// See crates/embed-component/src/lib.rs for the full rationale — the
// wit-bindgen `export!` macro's `#[export_name]` stubs sit inside a
// `const _: () = { ... }` that the native linker doesn't retain, so
// rustc's cdylib `-u <symbol>` flags become `<initial-undefines>` on
// macOS. Gating on `target_arch = "wasm32"` keeps the wasm build
// byte-identical while unbreaking the native cdylib link.
#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);

#[cfg(test)]
mod decode_tests {
    //! Roundtrip tests for the M10.6 in-crate image decoder. Ported
    //! verbatim from the retired `image-codec-provider-image` — same
    //! coverage now that the codec lives inside detect-component.
    use super::*;

    #[test]
    fn decodes_synthesized_png() {
        use image::{ImageBuffer, Rgb};
        let mut img = ImageBuffer::from_pixel(4u32, 3u32, Rgb([200u8, 100, 50]));
        img.put_pixel(0, 0, Rgb([255, 0, 0]));

        let mut bytes: Vec<u8> = Vec::new();
        {
            let mut cursor = std::io::Cursor::new(&mut bytes);
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .unwrap();
        }

        let decoded = decode_rgb(&bytes, ImageFormat::Png).unwrap();
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 3);
        assert_eq!(decoded.rgb.len(), 4 * 3 * 3);
        // First pixel is (255, 0, 0).
        assert_eq!(&decoded.rgb[..3], &[255, 0, 0]);
        // Second pixel is (200, 100, 50).
        assert_eq!(&decoded.rgb[3..6], &[200, 100, 50]);
    }

    #[test]
    fn rejects_empty_bytes() {
        let out = decode_rgb(&[], ImageFormat::Png);
        assert!(matches!(out, Err(VisionError::InvalidInput(_))));
    }

    #[test]
    fn rejects_garbage_bytes() {
        let out = decode_rgb(b"not a real png", ImageFormat::Png);
        assert!(matches!(out, Err(VisionError::InvalidInput(_))));
    }
}
