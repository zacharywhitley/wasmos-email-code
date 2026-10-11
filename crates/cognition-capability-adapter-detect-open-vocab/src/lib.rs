//! Initial slice of the open-vocabulary detect adapter — a fourth
//! in-tree implementer of
//! [`Cognition::detect`](cognition_capability_api::Cognition::detect)
//! that covers **text-conditioned** object detection
//! (YOLO-World / Grounding-DINO shape).
//!
//! # Design
//!
//! The cognition capability API already accommodates open-vocab
//! detection **without any WIT or trait extension**: the
//! [`DetectRequest`] carries an [`InvocationOptions`] whose
//! `parameters` map is documented as reserving `"labels"` for
//! zero-shot / open-vocab detectors (see the type-level docs on
//! `cognition_capability_api::request::DetectRequest`).
//!
//! Concretely:
//!
//! ```text
//! DetectRequest {
//!     input: Value::Image(_),
//!     options: InvocationOptions {
//!         parameters: {
//!             "labels":         ["person", "red car", "dog"],
//!             "threshold":      0.30,      // optional
//!             "iou-threshold":  0.7,       // optional
//!             "max-detections": 100,       // optional
//!         },
//!         ..
//!     },
//!     ..
//! }
//! ```
//!
//! and each returned [`DetectedObject`] has:
//!
//! * `label`  — the prompt string that matched (e.g. `"red car"`),
//! * `score`  — the model's confidence in `[0.0, 1.0]`,
//! * `region` — the source-pixel-space `Box2D`,
//! * `id`     — the **prompt-class-index** as a stringified integer
//!              (`"0"`, `"1"`, `"2"`, ...) so downstream code can
//!              pair a detection with the exact slot in the
//!              caller's prompt list without string compare.
//!
//! Reusing `DetectedObject.id` for the prompt-class-index is
//! consistent with its docs — "caller-defined format ... consumers
//! treat the value opaquely" — and keeps this adapter additive
//! against the existing result schema.
//!
//! # WIT surface
//!
//! `wit/vision.wit` `detect` currently takes `detection-options`
//! with three fields (`confidence-threshold`, `iou-threshold`,
//! `max-detections`).  The WIT-side extension for open-vocab is
//! *one additive record field* — `prompt-classes:
//! option<list<string>>` on `detection-options` — matching the
//! project's WIT-extension-over-shim discipline (memory:
//! `wit_extension_preference.md`).  That change is scoped to
//! callers speaking the semantic `vision.detect` verb; this
//! adapter drives its backend directly through the capability
//! trait and does not need the WIT field for its own operation.
//!
//! # Backend
//!
//! The concrete inference substrate is behind an
//! [`OpenVocabDetectBackend`] trait.  Under the `ort-native`
//! feature the crate ships a real
//! [`YoloWorldOnnxBackend`] that drives an Ultralytics
//! `.set_classes(...)`-fused YOLO-World ONNX export via native
//! ONNX Runtime (same pin every other ORT consumer in the
//! workspace uses).  The shell + trait + tests all compile and
//! run without that feature — same pattern as the sibling
//! `cognition-capability-adapter-detect-composed`.  A legacy
//! `yolo-world` feature is preserved as an alias for `ort-native`
//! so any downstream `--features yolo-world` invocation keeps
//! working.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::{
    request::DetectRequest,
    result::{Box2D, DetectedObject, Detection, Region},
    value::{Image, PixelFormat, Value},
    CapabilityError, Cognition, Result,
};

// ── Public types ─────────────────────────────────────────────────

/// One raw detection returned by an [`OpenVocabDetectBackend`].
/// All fields in source-image pixel coordinates; the adapter
/// converts to [`Region::Box2D`] at result-assembly time and pairs
/// the `prompt_class_index` with the corresponding caller-supplied
/// prompt string.
#[derive(Debug, Clone, PartialEq)]
pub struct RawOpenVocabDetection {
    /// Which slot in the caller's prompt list this detection
    /// matched.  Must be `< labels.len()`; the adapter validates.
    pub prompt_class_index: u32,
    /// Model confidence in `[0.0, 1.0]`.
    pub confidence: f32,
    /// Top-left X in source-image pixels.
    pub pixel_x: f32,
    /// Top-left Y in source-image pixels.
    pub pixel_y: f32,
    /// Box width in source-image pixels.
    pub pixel_width: f32,
    /// Box height in source-image pixels.
    pub pixel_height: f32,
}

/// Runner-side detection knobs — mirrors the sibling detect
/// adapter's `BackendOptions` and extends it with the caller's
/// **prompt** (the list of text class strings).  The adapter fills
/// these from `InvocationOptions.parameters`.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenVocabBackendOptions {
    /// The caller's prompt — one entry per class of interest.  The
    /// adapter enforces non-empty at call time.  Order is
    /// significant: backends must return
    /// [`RawOpenVocabDetection::prompt_class_index`] as the
    /// zero-based index into this slice.
    pub labels: Vec<String>,
    /// Score threshold (per-detection).  `None` uses the backend's
    /// documented default.
    pub confidence_threshold: Option<f32>,
    /// IOU threshold for per-class NMS.  `None` uses the backend's
    /// documented default.
    pub iou_threshold: Option<f32>,
    /// Cap on returned detections post-NMS.  `None` uses the
    /// backend's documented default.
    pub max_detections: Option<u32>,
}

/// Zero-copy view of the caller-supplied image bytes handed to an
/// [`OpenVocabDetectBackend`].  The adapter owns the underlying
/// storage; the backend borrows for the duration of one `run` call.
#[derive(Debug, Clone, Copy)]
pub struct BackendImage<'a> {
    /// Raw pixel bytes, row-major, no padding.
    pub data: &'a [u8],
    /// Pixel layout of `data`.
    pub format: PixelFormat,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// The concrete open-vocab detection substrate behind
/// [`OpenVocabDetectAdapter`].  Extracted as a trait so unit tests
/// can drive the type-marshalling + prompt-parsing paths without a
/// live ONNX runtime + model bundle on disk.
pub trait OpenVocabDetectBackend: Send + Sync {
    /// Run open-vocab detection on a raw pixel buffer against the
    /// prompt in `options.labels`.
    ///
    /// Backends must return each detection with
    /// [`RawOpenVocabDetection::prompt_class_index`] as the
    /// zero-based index into `options.labels`; the adapter
    /// verifies the index is in range.
    fn run(
        &self,
        image: BackendImage<'_>,
        options: OpenVocabBackendOptions,
    ) -> core::result::Result<Vec<RawOpenVocabDetection>, String>;
}

/// Adapter that implements [`Cognition::detect`] as a text-
/// conditioned open-vocabulary detector via a pluggable
/// [`OpenVocabDetectBackend`].
pub struct OpenVocabDetectAdapter {
    backend: Box<dyn OpenVocabDetectBackend>,
}

impl OpenVocabDetectAdapter {
    /// Construct the adapter from a caller-supplied backend.
    pub fn new(backend: Box<dyn OpenVocabDetectBackend>) -> Self {
        Self { backend }
    }
}

impl Cognition for OpenVocabDetectAdapter {
    fn detect(&self, req: DetectRequest) -> Result<Detection> {
        let image = match req.input {
            Value::Image(img) => img,
            other => {
                return Err(CapabilityError::InputMismatch(format!(
                    "detect-open-vocab requires Value::Image; got {:?}",
                    other.modality()
                )));
            }
        };

        require_supported_pixel_format(image.format)?;
        require_matching_buffer_size(&image)?;

        let options = parse_open_vocab_options(&req.options.parameters)?;

        // Non-empty prompt is the *defining* precondition of
        // open-vocab detection.  A fixed-vocab caller belongs on
        // ComposedDetectAdapter (COCO-labeled YOLOv8), not here.
        if options.labels.is_empty() {
            return Err(CapabilityError::InputMismatch(
                "detect-open-vocab requires options.parameters[\"labels\"] \
                 to be a non-empty array of class strings"
                    .into(),
            ));
        }

        let bytes = match image.data.as_bytes() {
            Some(b) => b,
            None => {
                return Err(CapabilityError::InputMismatch(
                    "detect-open-vocab requires host-buffer Value::Image data; \
                     Buffer::External is not resolvable from the adapter — \
                     resolve via the runtime layer first"
                        .into(),
                ));
            }
        };
        let view = BackendImage {
            data: bytes,
            format: image.format,
            width: image.width,
            height: image.height,
        };

        let labels = options.labels.clone();
        let raw = self
            .backend
            .run(view, options)
            .map_err(CapabilityError::Runtime)?;

        let labels_len = labels.len() as u32;
        let objects = raw
            .into_iter()
            .map(|d| -> Result<DetectedObject> {
                if d.prompt_class_index >= labels_len {
                    return Err(CapabilityError::Invariant(format!(
                        "detect-open-vocab backend returned \
                         prompt_class_index={} but prompt has {} entries",
                        d.prompt_class_index, labels_len
                    )));
                }
                let label = labels[d.prompt_class_index as usize].clone();
                Ok(DetectedObject {
                    label,
                    score: d.confidence,
                    region: Region::Box2D(Box2D {
                        x: d.pixel_x,
                        y: d.pixel_y,
                        width: d.pixel_width,
                        height: d.pixel_height,
                    }),
                    id: Some(d.prompt_class_index.to_string()),
                    is_thing: None,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Detection { objects })
    }
}

// ── Helpers ──────────────────────────────────────────────────────

fn require_supported_pixel_format(fmt: PixelFormat) -> Result<()> {
    match fmt {
        PixelFormat::Rgb8 | PixelFormat::Rgba8 | PixelFormat::Gray8 => Ok(()),
        other => Err(CapabilityError::InputMismatch(format!(
            "detect-open-vocab: pixel format {other:?} is not supported by \
             this adapter; supported: rgb8, rgba8, gray8"
        ))),
    }
}

fn require_matching_buffer_size(image: &Image) -> Result<()> {
    let bpp = match image.format {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => 1,
        _ => return Ok(()), // rejected earlier
    };
    let expected = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or_else(|| {
            CapabilityError::InputMismatch(format!(
                "detect-open-vocab: image dims {} x {} overflow usize",
                image.width, image.height
            ))
        })?;
    match image.data.len() {
        Some(actual) if actual == expected => Ok(()),
        Some(actual) => Err(CapabilityError::InputMismatch(format!(
            "detect-open-vocab: image data length {actual} does not match \
             width * height * bpp = {} * {} * {} = {expected}",
            image.width, image.height, bpp,
        ))),
        None => Err(CapabilityError::InputMismatch(
            "detect-open-vocab: image data is External; cannot verify length".into(),
        )),
    }
}

fn parse_open_vocab_options(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<OpenVocabBackendOptions> {
    use cognition_capability_adapter_core::{
        parse_optional_f32, parse_optional_string_list, parse_optional_u32,
    };
    Ok(OpenVocabBackendOptions {
        labels: parse_optional_string_list(params, "labels")?,
        confidence_threshold: parse_optional_f32(params, "threshold")?,
        iou_threshold: parse_optional_f32(params, "iou-threshold")?,
        max_detections: parse_optional_u32(params, "max-detections")?,
    })
}

// ── YOLO-World backend (real ORT) ───────────────────────────────

#[cfg(feature = "ort-native")]
mod ort_backend {
    //! Real ORT-backed YOLO-World runner.  Loads a
    //! `.set_classes(...)`-fused Ultralytics YOLO-World ONNX export
    //! (single `images` input, single `[1, 4 + N_classes, N_anchors]`
    //! output) and reproduces the standard YOLOv8-family pipeline:
    //! letterbox → CHW f32 (÷255) → ORT run → argmax-over-classes →
    //! per-class NMS → undo-letterbox to source pixels.
    //!
    //! # Xenova/yolo-world-s I/O shape investigation
    //!
    //! Ultralytics YOLO-World exports come in two flavours.  The
    //! "runtime" export ships **two** ONNX graphs (a CLIP text
    //! encoder + a visual head that takes projected text embeddings
    //! as a second input).  The "fused" export (`model.set_classes(
    //! prompts); model.export(format="onnx")`) bakes a specific
    //! prompt list into the graph and ships a **single** ONNX with
    //! the standard YOLOv8-like shape:
    //!
    //! ```text
    //! images: [1, 3, 640, 640] f32  ->  output0: [1, 4 + N_prompts, N_anchors] f32
    //! ```
    //!
    //! Xenova/yolo-world-s is a fused export in the second family —
    //! `session.inputs.len() == 1` and the first output has rank 3
    //! with dim1 = `4 + N_prompts`.  This backend supports that
    //! path directly: at `run` time we verify `dim1 == 4 +
    //! options.labels.len()` and decode.  The two-input path (real
    //! runtime open-vocab through a CLIP text encoder) is a
    //! documented gap: we detect it up front and return an
    //! actionable error naming both inputs, so callers get a clear
    //! "text encoder branch not implemented" line instead of an
    //! opaque ORT run failure.

    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use ort::session::Session;
    use ort::value::Value as OrtValue;

    use super::{
        BackendImage, OpenVocabBackendOptions, OpenVocabDetectBackend,
        RawOpenVocabDetection,
    };
    use cognition_capability_api::value::PixelFormat;

    /// YOLO-World's canonical input side length.  The Ultralytics
    /// export declares `[1, 3, 640, 640]` on the `images` input.
    pub const YOLO_WORLD_INPUT_SIZE: u32 = 640;

    /// Grey padding value — same as Ultralytics `LetterBox(fill_value=114)`.
    pub const PAD_VALUE: u8 = 114;

    /// Real ORT-backed YOLO-World runner.  Constructed via
    /// [`YoloWorldOnnxBackend::from_model_path`] against a
    /// `.set_classes(...)`-fused YOLO-World ONNX export.
    pub struct YoloWorldOnnxBackend {
        model_path: PathBuf,
        session: Mutex<Session>,
        input_name: String,
        output_name: String,
        input_count: usize,
    }

    impl std::fmt::Debug for YoloWorldOnnxBackend {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("YoloWorldOnnxBackend")
                .field("model_path", &self.model_path)
                .field("input_name", &self.input_name)
                .field("output_name", &self.output_name)
                .field("input_count", &self.input_count)
                .finish()
        }
    }

    impl YoloWorldOnnxBackend {
        /// Load a fused YOLO-World ONNX export from disk.  Returns
        /// a clean error if the file is missing or malformed — the
        /// caller can construct against a bad path in tests without
        /// leaking an ORT panic.
        pub fn from_model_path(model_path: impl Into<PathBuf>) -> Result<Self, String> {
            let model_path = model_path.into();
            if !model_path.exists() {
                return Err(format!(
                    "YoloWorldOnnxBackend: model file does not exist at {:?}",
                    model_path
                ));
            }
            let session = Session::builder()
                .and_then(|b| b.commit_from_file(&model_path))
                .map_err(|e| {
                    format!(
                        "YoloWorldOnnxBackend: ORT Session::commit_from_file({:?}) failed: {e}",
                        model_path
                    )
                })?;
            let input_name = session
                .inputs
                .first()
                .map(|i| i.name.clone())
                .ok_or_else(|| {
                    "YoloWorldOnnxBackend: loaded model declares zero inputs".to_string()
                })?;
            let output_name = session
                .outputs
                .first()
                .map(|o| o.name.clone())
                .ok_or_else(|| {
                    "YoloWorldOnnxBackend: loaded model declares zero outputs".to_string()
                })?;
            let input_count = session.inputs.len();
            Ok(Self {
                model_path,
                session: Mutex::new(session),
                input_name,
                output_name,
                input_count,
            })
        }

        /// Path the session was loaded from.  Load-bearing for
        /// error diagnostics; not used at inference time.
        pub fn model_path(&self) -> &Path {
            &self.model_path
        }
    }

    impl OpenVocabDetectBackend for YoloWorldOnnxBackend {
        fn run(
            &self,
            image: BackendImage<'_>,
            options: OpenVocabBackendOptions,
        ) -> core::result::Result<Vec<RawOpenVocabDetection>, String> {
            // The runtime open-vocab path (separate CLIP text
            // encoder → text embeddings input) is a documented gap.
            // Detect it up front so callers see an actionable line
            // instead of an opaque tensor-name error at run time.
            if self.input_count != 1 {
                return Err(format!(
                    "YoloWorldOnnxBackend at {:?}: model declares {} inputs — \
                     runtime open-vocabulary detection requires a CLIP text \
                     encoder branch that this adapter does not yet implement. \
                     Use a `model.set_classes(prompts); model.export(format=\"onnx\")` \
                     fused export (single `images` input) or land the text-encoder \
                     path as a follow-up.",
                    self.model_path, self.input_count,
                ));
            }

            // Decode the RGB HWC bytes out of the incoming view.
            // Accept Rgb8 / Rgba8 / Gray8 — same set the adapter
            // shell already validated on the way in.
            let rgb_hwc = to_rgb_hwc(&image)?;

            // Letterbox to 640x640 grey-padded, aspect-preserving.
            let target = YOLO_WORLD_INPUT_SIZE;
            let (canvas, info) = letterbox(&rgb_hwc, image.width, image.height, target)?;

            // HWC u8 → CHW f32 pre-divided by 255.
            let chw = normalise_to_chw(&canvas, target, target);

            // Build [1, 3, 640, 640] input tensor.
            let arr = ndarray::Array4::<f32>::from_shape_vec(
                (1, 3, target as usize, target as usize),
                chw,
            )
            .map_err(|e| format!("YoloWorldOnnxBackend: build input ndarray: {e}"))?;

            let mut sess = self
                .session
                .lock()
                .map_err(|_| "YoloWorldOnnxBackend: session mutex poisoned".to_string())?;

            let input_val = OrtValue::from_array(arr)
                .map_err(|e| format!("YoloWorldOnnxBackend: build input Value: {e}"))?;
            let outputs = sess
                .run(ort::inputs![self.input_name.clone() => input_val])
                .map_err(|e| format!("YoloWorldOnnxBackend: session run: {e}"))?;

            let out = outputs.get(self.output_name.as_str()).ok_or_else(|| {
                format!(
                    "YoloWorldOnnxBackend: session produced no `{}` output",
                    self.output_name
                )
            })?;
            let (shape, data) = out
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("YoloWorldOnnxBackend: extract output f32 tensor: {e}"))?;

            decode_yolo_world_output(
                &shape,
                &data,
                &options,
                info,
                image.width,
                image.height,
            )
        }
    }

    /// Letterbox: aspect-preserving resize onto a `target x target`
    /// canvas with grey padding.  Returns the RGB HWC canvas plus
    /// the transform info (scale + pad) needed to undo it.
    fn letterbox(
        rgb: &[u8],
        source_width: u32,
        source_height: u32,
        target: u32,
    ) -> Result<(Vec<u8>, LetterboxInfo), String> {
        if source_width == 0 || source_height == 0 || target == 0 {
            return Err(format!(
                "letterbox: zero-dim input {source_width}x{source_height} target {target}"
            ));
        }
        let expected = source_width as usize * source_height as usize * 3;
        if rgb.len() != expected {
            return Err(format!(
                "letterbox: rgb has {} bytes; expected {source_width}x{source_height}x3 = {expected}",
                rgb.len(),
            ));
        }
        let scale = (target as f32 / source_width as f32)
            .min(target as f32 / source_height as f32);
        let new_w = ((source_width as f32 * scale).round() as u32).max(1);
        let new_h = ((source_height as f32 * scale).round() as u32).max(1);
        let pad_x = (target - new_w) / 2;
        let pad_y = (target - new_h) / 2;
        let resized = resize_bilinear_rgb(rgb, source_width, source_height, new_w, new_h);
        let mut canvas = vec![PAD_VALUE; (target as usize) * (target as usize) * 3];
        for y in 0..new_h {
            let dst_row = ((pad_y + y) as usize) * (target as usize) * 3 + (pad_x as usize) * 3;
            let src_row = (y as usize) * (new_w as usize) * 3;
            let count = (new_w as usize) * 3;
            canvas[dst_row..dst_row + count].copy_from_slice(&resized[src_row..src_row + count]);
        }
        Ok((
            canvas,
            LetterboxInfo {
                scale,
                pad_x,
                pad_y,
            },
        ))
    }

    #[derive(Clone, Copy, Debug)]
    struct LetterboxInfo {
        scale: f32,
        pad_x: u32,
        pad_y: u32,
    }

    /// HWC u8 → CHW f32 pre-divided by 255.
    fn normalise_to_chw(hwc_rgb: &[u8], width: u32, height: u32) -> Vec<f32> {
        let pixels = (width as usize) * (height as usize);
        let mut out = vec![0f32; pixels * 3];
        let (r_plane, tail) = out.split_at_mut(pixels);
        let (g_plane, b_plane) = tail.split_at_mut(pixels);
        for i in 0..pixels {
            let base = i * 3;
            r_plane[i] = hwc_rgb[base] as f32 / 255.0;
            g_plane[i] = hwc_rgb[base + 1] as f32 / 255.0;
            b_plane[i] = hwc_rgb[base + 2] as f32 / 255.0;
        }
        out
    }

    /// Bilinear resample of an RGB HWC image.  Same recipe the
    /// composed detect chain (`detect-component/src/preprocess.rs`)
    /// uses — OpenCV/Pillow BILINEAR conventions.
    fn resize_bilinear_rgb(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
        let sw_f = sw as f32;
        let sh_f = sh as f32;
        let dw_f = dw as f32;
        let dh_f = dh as f32;
        let mut out = vec![0u8; (dw as usize) * (dh as usize) * 3];
        for y in 0..dh {
            let sy = ((y as f32 + 0.5) * sh_f / dh_f - 0.5).max(0.0);
            let y0 = sy.floor() as u32;
            let y1 = (y0 + 1).min(sh - 1);
            let dy = sy - y0 as f32;
            for x in 0..dw {
                let sx = ((x as f32 + 0.5) * sw_f / dw_f - 0.5).max(0.0);
                let x0 = sx.floor() as u32;
                let x1 = (x0 + 1).min(sw - 1);
                let dx = sx - x0 as f32;
                let idx = |xx: u32, yy: u32| -> usize {
                    (yy as usize * sw as usize + xx as usize) * 3
                };
                let a = idx(x0, y0);
                let b = idx(x1, y0);
                let c = idx(x0, y1);
                let d = idx(x1, y1);
                let w00 = (1.0 - dx) * (1.0 - dy);
                let w10 = dx * (1.0 - dy);
                let w01 = (1.0 - dx) * dy;
                let w11 = dx * dy;
                let out_base = ((y as usize) * (dw as usize) + (x as usize)) * 3;
                for ch in 0..3 {
                    let v = src[a + ch] as f32 * w00
                        + src[b + ch] as f32 * w10
                        + src[c + ch] as f32 * w01
                        + src[d + ch] as f32 * w11;
                    out[out_base + ch] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        out
    }

    /// Marshal an arbitrary supported [`BackendImage`] into an RGB
    /// HWC u8 buffer.  Rgb8 is a straight copy; Rgba8 drops the
    /// alpha channel; Gray8 broadcasts the single channel to all
    /// three.  Any other format is rejected up front (the adapter
    /// shell already narrows to this set, this is a defence in
    /// depth).
    fn to_rgb_hwc(image: &BackendImage<'_>) -> Result<Vec<u8>, String> {
        let pixels = (image.width as usize) * (image.height as usize);
        match image.format {
            PixelFormat::Rgb8 => {
                let expected = pixels * 3;
                if image.data.len() != expected {
                    return Err(format!(
                        "to_rgb_hwc: Rgb8 input has {} bytes; expected {expected}",
                        image.data.len()
                    ));
                }
                Ok(image.data.to_vec())
            }
            PixelFormat::Rgba8 => {
                let expected = pixels * 4;
                if image.data.len() != expected {
                    return Err(format!(
                        "to_rgb_hwc: Rgba8 input has {} bytes; expected {expected}",
                        image.data.len()
                    ));
                }
                let mut out = Vec::with_capacity(pixels * 3);
                for i in 0..pixels {
                    let base = i * 4;
                    out.push(image.data[base]);
                    out.push(image.data[base + 1]);
                    out.push(image.data[base + 2]);
                }
                Ok(out)
            }
            PixelFormat::Gray8 => {
                if image.data.len() != pixels {
                    return Err(format!(
                        "to_rgb_hwc: Gray8 input has {} bytes; expected {pixels}",
                        image.data.len()
                    ));
                }
                let mut out = Vec::with_capacity(pixels * 3);
                for &g in image.data {
                    out.push(g);
                    out.push(g);
                    out.push(g);
                }
                Ok(out)
            }
            other => Err(format!(
                "to_rgb_hwc: pixel format {other:?} not supported by YOLO-World \
                 backend (supported: Rgb8, Rgba8, Gray8)"
            )),
        }
    }

    /// Decode the YOLO-family `[1, R, C]` head into raw detections.
    ///
    /// `R = 4 + N_classes`; the 4 leading rows are cx/cy/w/h in the
    /// letterboxed 640-px pixel space.  Class scores are the
    /// remaining rows; we take per-column argmax (post-sigmoid, as
    /// per the fused Ultralytics export) and gate on the caller's
    /// confidence threshold, then per-class NMS, then undo
    /// letterbox to source-image pixels.
    fn decode_yolo_world_output(
        shape: &[i64],
        raw: &[f32],
        options: &OpenVocabBackendOptions,
        letterbox: LetterboxInfo,
        source_width: u32,
        source_height: u32,
    ) -> Result<Vec<RawOpenVocabDetection>, String> {
        if shape.len() != 3 {
            return Err(format!(
                "decode: expected rank-3 output [1, R, C]; got shape {shape:?}"
            ));
        }
        let batch = shape[0];
        let rows = shape[1] as usize;
        let cols = shape[2] as usize;
        if batch != 1 {
            return Err(format!("decode: expected batch=1; got {batch}"));
        }
        if rows < 5 {
            return Err(format!(
                "decode: expected >=5 rows (4 coord + >=1 class); got {rows}"
            ));
        }
        let num_classes = rows - 4;
        let labels_len = options.labels.len();
        if num_classes != labels_len {
            return Err(format!(
                "decode: model declares {num_classes} class rows but caller's \
                 prompt has {labels_len} entries — a fused YOLO-World export \
                 bakes the prompt list into the graph, so the two counts must \
                 match.  Re-export with `model.set_classes({:?})` or pass a \
                 matching prompt.",
                options.labels
            ));
        }
        let expected = rows * cols;
        if raw.len() != expected {
            return Err(format!(
                "decode: raw output has {} f32s; expected {rows}x{cols} = {expected}",
                raw.len()
            ));
        }

        let confidence_threshold = options.confidence_threshold.unwrap_or(0.25);
        let iou_threshold = options.iou_threshold.unwrap_or(0.7);
        let max_detections = options.max_detections.unwrap_or(300) as usize;

        // Argmax over classes per column, filter by confidence.
        // Row-major: raw[row * cols + col].
        #[derive(Clone)]
        struct Candidate {
            cx: f32,
            cy: f32,
            w: f32,
            h: f32,
            class_id: u32,
            score: f32,
        }
        let mut cands: Vec<Candidate> = Vec::new();
        for c in 0..cols {
            let mut best_id = 0usize;
            let mut best = raw[4 * cols + c];
            for k in 1..num_classes {
                let s = raw[(4 + k) * cols + c];
                if s > best {
                    best = s;
                    best_id = k;
                }
            }
            if best < confidence_threshold {
                continue;
            }
            cands.push(Candidate {
                cx: raw[c],
                cy: raw[cols + c],
                w: raw[2 * cols + c],
                h: raw[3 * cols + c],
                class_id: best_id as u32,
                score: best,
            });
        }

        // Per-class NMS.  Sort by (class_id, -score) so we can walk
        // per-class blocks in a single sweep — identical shape to
        // detect-component's postprocess.
        cands.sort_by(|a, b| {
            a.class_id
                .cmp(&b.class_id)
                .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
        });
        let mut keep: Vec<Candidate> = Vec::with_capacity(cands.len());
        let mut i = 0;
        while i < cands.len() {
            let mut j = i + 1;
            while j < cands.len() && cands[j].class_id == cands[i].class_id {
                j += 1;
            }
            // Greedy NMS over the [i, j) slice, already sorted desc.
            let mut kept_this_class: Vec<Candidate> = Vec::new();
            for cand in &cands[i..j] {
                let cand_xyxy = cxcywh_to_xyxy(cand.cx, cand.cy, cand.w, cand.h);
                let overlaps = kept_this_class.iter().any(|k| {
                    iou_xyxy(cand_xyxy, cxcywh_to_xyxy(k.cx, k.cy, k.w, k.h)) > iou_threshold
                });
                if !overlaps {
                    kept_this_class.push(cand.clone());
                }
            }
            keep.extend(kept_this_class);
            i = j;
        }

        // Cap total detections — sort by score desc, take top-N.
        keep.sort_by(|a, b| {
            b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)
        });
        keep.truncate(max_detections);

        // Undo letterbox to source-image pixel coords.  A point
        // `(x_lb, y_lb)` in the 640-px letterboxed space came from
        // `(x_src, y_src) = ((x_lb - pad_x) / scale, (y_lb - pad_y) / scale)`.
        let inv_scale = if letterbox.scale <= f32::EPSILON {
            1.0
        } else {
            1.0 / letterbox.scale
        };
        let pad_x = letterbox.pad_x as f32;
        let pad_y = letterbox.pad_y as f32;
        let src_w = source_width as f32;
        let src_h = source_height as f32;

        let mut out = Vec::with_capacity(keep.len());
        for cand in keep {
            let [x1, y1, x2, y2] = cxcywh_to_xyxy(cand.cx, cand.cy, cand.w, cand.h);
            let px1 = ((x1 - pad_x) * inv_scale).clamp(0.0, src_w);
            let py1 = ((y1 - pad_y) * inv_scale).clamp(0.0, src_h);
            let px2 = ((x2 - pad_x) * inv_scale).clamp(0.0, src_w);
            let py2 = ((y2 - pad_y) * inv_scale).clamp(0.0, src_h);
            let width = (px2 - px1).max(0.0);
            let height = (py2 - py1).max(0.0);
            out.push(RawOpenVocabDetection {
                prompt_class_index: cand.class_id,
                confidence: cand.score,
                pixel_x: px1,
                pixel_y: py1,
                pixel_width: width,
                pixel_height: height,
            });
        }
        Ok(out)
    }

    fn cxcywh_to_xyxy(cx: f32, cy: f32, w: f32, h: f32) -> [f32; 4] {
        let half_w = w * 0.5;
        let half_h = h * 0.5;
        [cx - half_w, cy - half_h, cx + half_w, cy + half_h]
    }

    fn iou_xyxy(a: [f32; 4], b: [f32; 4]) -> f32 {
        let ix1 = a[0].max(b[0]);
        let iy1 = a[1].max(b[1]);
        let ix2 = a[2].min(b[2]);
        let iy2 = a[3].min(b[3]);
        let iw = (ix2 - ix1).max(0.0);
        let ih = (iy2 - iy1).max(0.0);
        let inter = iw * ih;
        let area_a = (a[2] - a[0]).max(0.0) * (a[3] - a[1]).max(0.0);
        let area_b = (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0);
        let union = area_a + area_b - inter;
        if union <= 0.0 {
            0.0
        } else {
            inter / union
        }
    }
}

#[cfg(feature = "ort-native")]
pub use ort_backend::YoloWorldOnnxBackend;

#[cfg(feature = "ort-native")]
impl OpenVocabDetectAdapter {
    /// Convenience constructor: build an [`OpenVocabDetectAdapter`]
    /// backed by a real ORT-native [`YoloWorldOnnxBackend`] against
    /// the given `.set_classes(...)`-fused YOLO-World ONNX file.
    ///
    /// Returns the same clean error the underlying
    /// [`YoloWorldOnnxBackend::from_model_path`] returns — the
    /// caller can construct against a bad path in tests without
    /// leaking an ORT panic.
    pub fn ort_native(
        model_path: impl Into<std::path::PathBuf>,
    ) -> core::result::Result<Self, String> {
        let backend = YoloWorldOnnxBackend::from_model_path(model_path)?;
        Ok(Self::new(Box::new(backend)))
    }
}

// ── Stub backend for downstream integration harnesses ──

/// Deterministic in-process backend that returns a caller-supplied
/// slice of [`RawOpenVocabDetection`]s for every `run` call.  Ships
/// in the public API so downstream integration crates can wire the
/// adapter against a synthetic backend without pulling ORT + a
/// bundle on disk.  Mirrors
/// `cognition_capability_adapter_embed_dinov2::StubBackend`.
pub struct StubBackend {
    detections: Vec<RawOpenVocabDetection>,
}

impl StubBackend {
    /// Backend that returns the caller-supplied detection list
    /// verbatim on every call.
    pub fn detections(detections: Vec<RawOpenVocabDetection>) -> Self {
        Self { detections }
    }

    /// Backend that returns no detections.
    pub fn empty() -> Self {
        Self {
            detections: Vec::new(),
        }
    }
}

impl OpenVocabDetectBackend for StubBackend {
    fn run(
        &self,
        _image: BackendImage<'_>,
        _options: OpenVocabBackendOptions,
    ) -> core::result::Result<Vec<RawOpenVocabDetection>, String> {
        Ok(self.detections.clone())
    }
}

// ── Tests ───────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{ClassifyRequest, DetectRequest},
        value::{Buffer, ColorSpace, Text},
    };

    #[derive(Debug, Clone)]
    struct RecordedCall {
        image_width: u32,
        image_height: u32,
        image_bytes_len: usize,
        image_format: PixelFormat,
        options: OpenVocabBackendOptions,
    }

    type CallLog = std::sync::Arc<std::sync::Mutex<Option<RecordedCall>>>;

    struct FixedBackend {
        detections: Vec<RawOpenVocabDetection>,
        last_call: CallLog,
    }

    impl FixedBackend {
        fn new(detections: Vec<RawOpenVocabDetection>) -> (Self, CallLog) {
            let log: CallLog = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                Self {
                    detections,
                    last_call: log.clone(),
                },
                log,
            )
        }

        fn empty() -> Self {
            Self::new(vec![]).0
        }

        fn detections(dets: Vec<RawOpenVocabDetection>) -> Self {
            Self::new(dets).0
        }
    }

    impl OpenVocabDetectBackend for FixedBackend {
        fn run(
            &self,
            image: BackendImage<'_>,
            options: OpenVocabBackendOptions,
        ) -> core::result::Result<Vec<RawOpenVocabDetection>, String> {
            *self.last_call.lock().unwrap() = Some(RecordedCall {
                image_width: image.width,
                image_height: image.height,
                image_bytes_len: image.data.len(),
                image_format: image.format,
                options,
            });
            Ok(self.detections.clone())
        }
    }

    fn image_rgb8(width: u32, height: u32) -> Image {
        let bytes = vec![0u8; (width * height * 3) as usize];
        Image {
            data: Buffer::from_vec(bytes),
            format: PixelFormat::Rgb8,
            width,
            height,
            channels: 3,
            color_space: ColorSpace::SRgb,
        }
    }

    fn detect_req_with_prompt(image: Image, labels: &[&str]) -> DetectRequest {
        let labels_json = serde_json::Value::Array(
            labels
                .iter()
                .map(|s| serde_json::Value::String((*s).into()))
                .collect(),
        );
        DetectRequest {
            input: Value::Image(image),
            model: None,
            options: InvocationOptions::default().with_param("labels", labels_json),
        }
    }

    #[test]
    fn adapter_constructs_from_backend() {
        // The construct-and-hold-boxed shape exercised by the
        // resolver / adapter registry.
        let backend: Box<dyn OpenVocabDetectBackend> = Box::new(FixedBackend::empty());
        let _adapter = OpenVocabDetectAdapter::new(backend);
    }

    #[test]
    fn detect_returns_object_tagged_by_prompt_class_index() {
        let raw = RawOpenVocabDetection {
            prompt_class_index: 1, // matches "red car"
            confidence: 0.72,
            pixel_x: 100.0,
            pixel_y: 50.0,
            pixel_width: 60.0,
            pixel_height: 120.0,
        };
        let adapter = OpenVocabDetectAdapter::new(Box::new(FixedBackend::detections(vec![
            raw.clone(),
        ])));
        let out = adapter
            .detect(detect_req_with_prompt(
                image_rgb8(640, 480),
                &["person", "red car", "dog"],
            ))
            .unwrap();

        assert_eq!(out.objects.len(), 1);
        // .label carries the exact prompt string at that index —
        // verbatim from the caller's vocabulary, spec §6.
        assert_eq!(out.objects[0].label, "red car");
        assert_eq!(out.objects[0].score, 0.72);
        // .id encodes the prompt-class-index so downstream can
        // pair without a string compare against the prompt slice.
        assert_eq!(out.objects[0].id.as_deref(), Some("1"));
        match &out.objects[0].region {
            Region::Box2D(b) => {
                assert_eq!(b.x, 100.0);
                assert_eq!(b.y, 50.0);
                assert_eq!(b.width, 60.0);
                assert_eq!(b.height, 120.0);
            }
            other => panic!("expected Region::Box2D, got {other:?}"),
        }
    }

    #[test]
    fn detect_forwards_prompt_to_backend() {
        let (backend, log) = FixedBackend::new(vec![]);
        let adapter = OpenVocabDetectAdapter::new(Box::new(backend));
        adapter
            .detect(detect_req_with_prompt(
                image_rgb8(320, 240),
                &["person", "red car"],
            ))
            .unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.image_width, 320);
        assert_eq!(call.image_height, 240);
        assert_eq!(call.image_bytes_len, 320 * 240 * 3);
        assert_eq!(call.image_format, PixelFormat::Rgb8);
        assert_eq!(
            call.options.labels,
            vec!["person".to_string(), "red car".to_string()]
        );
    }

    #[test]
    fn detect_reads_threshold_iou_max_from_options_parameters() {
        let (backend, log) = FixedBackend::new(vec![]);
        let adapter = OpenVocabDetectAdapter::new(Box::new(backend));
        let mut req = detect_req_with_prompt(image_rgb8(64, 64), &["cat"]);
        req.options = req
            .options
            .with_param("threshold", serde_json::Value::from(0.30))
            .with_param("iou-threshold", serde_json::Value::from(0.5))
            .with_param("max-detections", serde_json::Value::from(100));
        adapter.detect(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.options.confidence_threshold, Some(0.30_f32));
        assert_eq!(call.options.iou_threshold, Some(0.5_f32));
        assert_eq!(call.options.max_detections, Some(100));
    }

    #[test]
    fn detect_rejects_missing_prompt() {
        let adapter = OpenVocabDetectAdapter::new(Box::new(FixedBackend::empty()));
        // No "labels" parameter at all.
        let req = DetectRequest {
            input: Value::Image(image_rgb8(64, 64)),
            model: None,
            options: InvocationOptions::default(),
        };
        let err = adapter.detect(req).unwrap_err();
        match err {
            CapabilityError::InputMismatch(msg) => {
                assert!(msg.contains("labels"), "got {msg}")
            }
            other => panic!("expected InputMismatch, got {other:?}"),
        }
    }

    #[test]
    fn detect_rejects_empty_prompt() {
        let adapter = OpenVocabDetectAdapter::new(Box::new(FixedBackend::empty()));
        let req = DetectRequest {
            input: Value::Image(image_rgb8(64, 64)),
            model: None,
            options: InvocationOptions::default()
                .with_param("labels", serde_json::Value::Array(vec![])),
        };
        let err = adapter.detect(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn detect_rejects_non_string_prompt_entry() {
        let adapter = OpenVocabDetectAdapter::new(Box::new(FixedBackend::empty()));
        let bad_labels = serde_json::Value::Array(vec![
            serde_json::Value::String("cat".into()),
            serde_json::Value::from(42),
        ]);
        let req = DetectRequest {
            input: Value::Image(image_rgb8(64, 64)),
            model: None,
            options: InvocationOptions::default().with_param("labels", bad_labels),
        };
        let err = adapter.detect(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn detect_rejects_non_image_input() {
        let adapter = OpenVocabDetectAdapter::new(Box::new(FixedBackend::empty()));
        let req = DetectRequest {
            input: Value::Text(Text {
                content: "not an image".into(),
                language: None,
            }),
            model: None,
            options: InvocationOptions::default()
                .with_param("labels", serde_json::json!(["cat"])),
        };
        let err = adapter.detect(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn detect_rejects_out_of_range_prompt_index() {
        // Backend misbehaves — returns an index past the end of
        // the prompt.  Adapter must catch it as an Invariant so a
        // buggy runner surfaces cleanly instead of index-panicking.
        let bogus = RawOpenVocabDetection {
            prompt_class_index: 5,
            confidence: 0.9,
            pixel_x: 0.0,
            pixel_y: 0.0,
            pixel_width: 10.0,
            pixel_height: 10.0,
        };
        let adapter =
            OpenVocabDetectAdapter::new(Box::new(FixedBackend::detections(vec![bogus])));
        let err = adapter
            .detect(detect_req_with_prompt(image_rgb8(64, 64), &["cat", "dog"]))
            .unwrap_err();
        match err {
            CapabilityError::Invariant(msg) => {
                assert!(msg.contains("prompt_class_index"), "got {msg}")
            }
            other => panic!("expected Invariant, got {other:?}"),
        }
    }

    #[test]
    fn detect_backend_error_becomes_capability_runtime_error() {
        struct FailingBackend;
        impl OpenVocabDetectBackend for FailingBackend {
            fn run(
                &self,
                _image: BackendImage<'_>,
                _options: OpenVocabBackendOptions,
            ) -> core::result::Result<Vec<RawOpenVocabDetection>, String> {
                Err("simulated yolo-world failure".into())
            }
        }
        let adapter = OpenVocabDetectAdapter::new(Box::new(FailingBackend));
        let err = adapter
            .detect(detect_req_with_prompt(image_rgb8(64, 64), &["cat"]))
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("simulated yolo-world failure"), "got {msg}")
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn detect_empty_result_returns_empty_detection() {
        let adapter = OpenVocabDetectAdapter::new(Box::new(FixedBackend::empty()));
        let out = adapter
            .detect(detect_req_with_prompt(image_rgb8(64, 64), &["cat"]))
            .unwrap();
        assert!(out.objects.is_empty());
    }

    #[test]
    fn other_operations_still_return_no_match() {
        let adapter = OpenVocabDetectAdapter::new(Box::new(FixedBackend::empty()));
        let err = adapter
            .classify(ClassifyRequest {
                input: Value::Text(Text {
                    content: "x".into(),
                    language: None,
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
    }

    // ── ORT-native lane: construction against a missing bundle ─
    //
    // Real inference smoke against a live YOLO-World bundle is
    // gated behind `YOLO_WORLD_BUNDLE_DIR` at the integration
    // layer.  These tests only verify the construction path
    // surfaces a clean error when the caller points at nothing.
    #[cfg(feature = "ort-native")]
    #[test]
    fn ort_native_backend_rejects_missing_model_path() {
        let missing = std::path::PathBuf::from("/tmp/definitely-not-a-yolo-world-model.onnx");
        let err = YoloWorldOnnxBackend::from_model_path(&missing).unwrap_err();
        assert!(
            err.contains("does not exist"),
            "expected 'does not exist' in error, got: {err}"
        );
        assert!(
            err.contains("YoloWorldOnnxBackend"),
            "expected backend name in error, got: {err}"
        );
    }

    #[cfg(feature = "ort-native")]
    #[test]
    fn ort_native_adapter_constructor_bubbles_missing_path_error() {
        let missing = std::path::PathBuf::from("/tmp/definitely-not-a-yolo-world-model.onnx");
        // `OpenVocabDetectAdapter` doesn't derive Debug (holds a
        // `Box<dyn OpenVocabDetectBackend>`), so drop the Ok arm
        // by hand rather than calling `.unwrap_err()`.
        let err = match OpenVocabDetectAdapter::ort_native(&missing) {
            Ok(_) => panic!("expected Err for missing path"),
            Err(e) => e,
        };
        assert!(
            err.contains("does not exist"),
            "expected 'does not exist' in error, got: {err}"
        );
    }
}
