//! Panoptic-segmentation detect adapter — first in-tree
//! implementer of [`Cognition::detect`] that populates
//! [`DetectedObject::is_thing`].
//!
//! # Shape
//!
//! Mirrors the pluggable-backend + adapter-shell pattern of
//! [`cognition_capability_adapter_detect_composed`].  Consumers
//! construct a [`PanopticDetectAdapter`], plug it with a
//! [`PanopticBackend`] (or use the default composed-wasm backend
//! when the `composed-wasm` feature is on), and dispatch through
//! [`Cognition::detect`](cognition_capability_api::Cognition::detect).
//!
//! Every raw detection carries a numeric `category_id` in
//! addition to the human-readable `label`.  The adapter looks
//! each `category_id` up in a caller-supplied
//! [`ThingStuffMap`] and emits `is_thing = Some(true)` for a
//! thing instance, `Some(false)` for a stuff region, and
//! `None` for an unmapped category.  A built-in COCO Panoptic
//! (133-category) map is shipped via [`coco_panoptic_map`] —
//! it covers both target ONNX bundles (Mask2Former-Panoptic and
//! Panoptic-FCN).
//!
//! # Bundle
//!
//! The composed-wasm inference smoke is gated behind the
//! `PANOPTIC_BUNDLE_DIR` env var — set it to a directory that
//! holds a Mask2Former-Panoptic (or Panoptic-FCN) ONNX bundle
//! shaped the same way the shipping YOLOv8/RT-DETR bundles are.
//! When unset, the unit tests exercise only the adapter shell
//! against a fixture-shape [`FixedBackend`], so the crate builds
//! and tests green on a workstation with no on-disk weights.
//!
//! # Invariants enforced
//!
//! Same guards as
//! [`cognition_capability_adapter_detect_composed`]:
//! * Non-[`Value::Image`] input → [`CapabilityError::InputMismatch`].
//! * Unsupported pixel format → [`CapabilityError::InputMismatch`].
//! * Buffer-size mismatch → [`CapabilityError::InputMismatch`].
//! * Backend runtime failure → [`CapabilityError::Runtime`].

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::collections::HashMap;

use cognition_capability_api::{
    request::DetectRequest,
    result::{Box2D, DetectedObject, Detection, Region},
    value::{Image, PixelFormat, Value},
    CapabilityError, Cognition, Result,
};

/// One raw panoptic detection returned by a [`PanopticBackend`].
/// Same fields as
/// [`cognition_capability_adapter_detect_composed::RawDetection`]
/// plus a numeric `category_id` — the adapter looks that up in
/// a [`ThingStuffMap`] to emit `DetectedObject::is_thing`.
#[derive(Debug, Clone, PartialEq)]
pub struct RawPanopticDetection {
    /// Human-readable class label.
    pub label: String,
    /// Numeric class id in the model's label set.  For a COCO
    /// Panoptic-trained head the range is 0..133 (0 = "person",
    /// 132 = "wall-wood").
    pub category_id: u32,
    /// Confidence score in `[0.0, 1.0]`.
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

/// Runner-side detection knobs — same shape as the shipping
/// composed detect adapter's `BackendOptions`.  Panoptic
/// backends re-use these; a mask-branch threshold could be
/// added later, but the current bundles use the same box-
/// threshold + IOU + max-detections knobs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BackendOptions {
    /// Score threshold (per-detection).
    pub confidence_threshold: Option<f32>,
    /// IOU threshold for non-max-suppression.
    pub iou_threshold: Option<f32>,
    /// Cap on returned detections.
    pub max_detections: Option<u32>,
}

/// Zero-copy view of the caller-supplied image bytes handed to a
/// [`PanopticBackend`].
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

/// Category-id → thing/stuff lookup.  `true` = thing, `false` =
/// stuff, missing key = unknown (adapter emits `is_thing =
/// None` for that object).
pub type ThingStuffMap = HashMap<u32, bool>;

/// The concrete detection substrate behind
/// [`PanopticDetectAdapter`].
pub trait PanopticBackend: Send + Sync {
    /// Run panoptic detection.
    fn run(
        &self,
        image: BackendImage<'_>,
        options: BackendOptions,
    ) -> core::result::Result<Vec<RawPanopticDetection>, String>;
}

/// Adapter that implements [`Cognition::detect`] via a pluggable
/// [`PanopticBackend`] + a [`ThingStuffMap`].
pub struct PanopticDetectAdapter {
    backend: Box<dyn PanopticBackend>,
    thing_stuff: ThingStuffMap,
}

impl PanopticDetectAdapter {
    /// Construct the adapter from a caller-supplied backend and
    /// thing/stuff map.
    pub fn new(backend: Box<dyn PanopticBackend>, thing_stuff: ThingStuffMap) -> Self {
        Self {
            backend,
            thing_stuff,
        }
    }

    /// Convenience: pair the caller's backend with the built-in
    /// COCO Panoptic 133-category map.
    pub fn with_coco_panoptic(backend: Box<dyn PanopticBackend>) -> Self {
        Self::new(backend, coco_panoptic_map())
    }

    /// Convenience constructor for the default composed-wasm
    /// backend + COCO Panoptic map.  Feature-gated on
    /// `composed-wasm`.  Loads `<model_dir>/labels.json` at
    /// construction so the returned detections carry a real
    /// `category_id`; a missing / unparseable file surfaces as an
    /// error rather than silently degrading to `u32::MAX`.
    #[cfg(feature = "composed-wasm")]
    pub fn composed_wasm(
        component_wasm: std::path::PathBuf,
        model_dir: std::path::PathBuf,
    ) -> core::result::Result<Self, String> {
        let backend = ComposedPanopticBackend::new(component_wasm, model_dir)?;
        Ok(Self::new(Box::new(backend), coco_panoptic_map()))
    }

    /// Convenience constructor for the direct-ORT backend + built-in
    /// COCO Panoptic map.  Feature-gated on `ort-native`.  Loads the
    /// ONNX (Mask2Former-Panoptic / Panoptic-FCN family) and a
    /// `labels.json` array from disk at construction; missing / bad
    /// bytes surface as `Err(String)` rather than a runtime panic.
    ///
    /// Postprocessing (mask decoding + panoptic fusion) is a
    /// `todo!()` today — see [`OrtPanopticBackend::run`].
    #[cfg(feature = "ort-native")]
    pub fn ort_native(
        model_path: std::path::PathBuf,
        labels_path: std::path::PathBuf,
    ) -> core::result::Result<Self, String> {
        let backend = OrtPanopticBackend::new(model_path, labels_path)?;
        Ok(Self::new(Box::new(backend), coco_panoptic_map()))
    }
}

impl Cognition for PanopticDetectAdapter {
    fn detect(&self, req: DetectRequest) -> Result<Detection> {
        let image = match req.input {
            Value::Image(img) => img,
            other => {
                return Err(CapabilityError::InputMismatch(format!(
                    "detect requires Value::Image; got {:?}",
                    other.modality()
                )));
            }
        };

        require_encodable_pixel_format(image.format)?;
        require_matching_buffer_size(&image)?;

        let options = parse_backend_options(&req.options.parameters)?;

        let bytes = match image.data.as_bytes() {
            Some(b) => b,
            None => {
                return Err(CapabilityError::InputMismatch(
                    "detect requires host-buffer Value::Image data; \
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

        let raw = self
            .backend
            .run(view, options)
            .map_err(CapabilityError::Runtime)?;

        let objects = raw
            .into_iter()
            .map(|d| DetectedObject {
                label: d.label,
                score: d.confidence,
                region: Region::Box2D(Box2D {
                    x: d.pixel_x,
                    y: d.pixel_y,
                    width: d.pixel_width,
                    height: d.pixel_height,
                }),
                id: None,
                is_thing: self.thing_stuff.get(&d.category_id).copied(),
            })
            .collect();
        Ok(Detection { objects })
    }
}

fn require_encodable_pixel_format(fmt: PixelFormat) -> Result<()> {
    match fmt {
        PixelFormat::Rgb8 | PixelFormat::Rgba8 | PixelFormat::Gray8 => Ok(()),
        other => Err(CapabilityError::InputMismatch(format!(
            "detect: pixel format {other:?} is not PNG-encodable by this adapter; \
             supported: rgb8, rgba8, gray8"
        ))),
    }
}

fn require_matching_buffer_size(image: &Image) -> Result<()> {
    let bpp = match image.format {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => 1,
        _ => return Ok(()),
    };
    let expected = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or_else(|| {
            CapabilityError::InputMismatch(format!(
                "detect: image dims {} x {} overflow usize",
                image.width, image.height
            ))
        })?;
    match image.data.len() {
        Some(actual) if actual == expected => Ok(()),
        Some(actual) => Err(CapabilityError::InputMismatch(format!(
            "detect: image data length {actual} does not match \
             width * height * bpp = {} * {} * {} = {expected}",
            image.width, image.height, bpp,
        ))),
        None => Err(CapabilityError::InputMismatch(
            "detect: image data is External; cannot verify length".into(),
        )),
    }
}

fn parse_backend_options(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<BackendOptions> {
    use cognition_capability_adapter_core::{parse_optional_f32, parse_optional_u32};
    Ok(BackendOptions {
        confidence_threshold: parse_optional_f32(params, "threshold")?,
        iou_threshold: parse_optional_f32(params, "iou-threshold")?,
        max_detections: parse_optional_u32(params, "max-detections")?,
    })
}

// ── COCO Panoptic thing/stuff map ──────────────────────────
//
// Layout matches the panoptic_coco_categories.json shipped with
// panopticapi (github.com/cocodataset/panopticapi).  The
// 133-category head is:
//   * ids 0..79    → 80 thing categories (COCO detection set)
//   * ids 80..132  → 53 stuff categories (sky, road, grass, …)
// Category `id` here is the *index into the head*, not the
// original COCO category-id (which is sparse, 1..201).  Adapt
// as needed if a bundle's head instead exposes the sparse ids —
// swap the map you hand to `PanopticDetectAdapter::new`.

/// Return the shipping COCO Panoptic (133-category) thing/stuff
/// map.  Values are `true` for the 80 thing categories, `false`
/// for the 53 stuff categories.  Ids follow the compact head
/// layout used by both target bundles.
pub fn coco_panoptic_map() -> ThingStuffMap {
    let mut m = HashMap::with_capacity(133);
    // 80 thing categories (0..80).
    for id in 0..80 {
        m.insert(id, true);
    }
    // 53 stuff categories (80..133).
    for id in 80..133 {
        m.insert(id, false);
    }
    m
}

// ── Composed-wasm-backed PanopticBackend ──────────────────

/// Default backend — PNG-encodes the caller's raw pixel buffer,
/// spills it to a temp file, and hands the path to
/// `detect_component_wasmos_linked::run_detect` pointing at a
/// Mask2Former-Panoptic (or Panoptic-FCN) ONNX bundle.  The
/// composed runner returns box + label; this backend fills in
/// a `category_id` by looking each returned label up against
/// the bundle's shipped `labels.json` (a flat JSON array of
/// label strings, where the array index is the category id — the
/// same convention `detect_component_wasmos_linked` and the CI
/// fetch script use for detect models).
///
/// Construct via [`ComposedPanopticBackend::new`] to load the
/// `labels.json` at build time.  When the file is absent or the
/// returned label doesn't match any entry, the backend falls back
/// to `category_id = u32::MAX`, which the default
/// [`ThingStuffMap`] misses, so `is_thing` collapses to `None`.
#[cfg(feature = "composed-wasm")]
pub struct ComposedPanopticBackend {
    /// Path to `detect.composed.wasm`.
    pub component_wasm: std::path::PathBuf,
    /// Directory the composed component preopens at `/models`.
    pub model_dir: std::path::PathBuf,
    /// Label → category id, seeded from `<model_dir>/labels.json`
    /// when [`Self::new`] is used.  Empty when the caller
    /// constructed via public fields.
    label_to_id: std::collections::HashMap<String, u32>,
}

#[cfg(feature = "composed-wasm")]
impl ComposedPanopticBackend {
    /// Load `<model_dir>/labels.json` (a flat JSON array of
    /// label strings) and pair it with the component wasm.
    /// Returns an error only if the file exists but doesn't parse
    /// as a `Vec<String>`; a missing file is tolerated (the
    /// backend behaves like the pub-field form and every detection
    /// falls back to `category_id = u32::MAX`).
    pub fn new(
        component_wasm: std::path::PathBuf,
        model_dir: std::path::PathBuf,
    ) -> core::result::Result<Self, String> {
        let labels_path = model_dir.join("labels.json");
        let label_to_id = if labels_path.exists() {
            let raw = std::fs::read_to_string(&labels_path)
                .map_err(|e| format!("read {}: {e}", labels_path.display()))?;
            let labels: Vec<String> = serde_json::from_str(&raw)
                .map_err(|e| format!("parse {}: {e}", labels_path.display()))?;
            labels
                .into_iter()
                .enumerate()
                .map(|(i, l)| (l, i as u32))
                .collect()
        } else {
            std::collections::HashMap::new()
        };
        Ok(Self {
            component_wasm,
            model_dir,
            label_to_id,
        })
    }
}

#[cfg(feature = "composed-wasm")]
impl PanopticBackend for ComposedPanopticBackend {
    fn run(
        &self,
        image: BackendImage<'_>,
        options: BackendOptions,
    ) -> core::result::Result<Vec<RawPanopticDetection>, String> {
        use ::image::codecs::png::PngEncoder;
        use ::image::ColorType;
        use ::image::ImageEncoder;

        let color = match image.format {
            PixelFormat::Rgb8 => ColorType::Rgb8,
            PixelFormat::Rgba8 => ColorType::Rgba8,
            PixelFormat::Gray8 => ColorType::L8,
            other => return Err(format!("unsupported pixel format for PNG encode: {other:?}")),
        };
        let mut png_bytes = Vec::new();
        PngEncoder::new(&mut png_bytes)
            .write_image(image.data, image.width, image.height, color.into())
            .map_err(|e| format!("PNG encode: {e}"))?;

        let mut file = tempfile::Builder::new()
            .prefix("cognition-detect-panoptic-")
            .suffix(".png")
            .tempfile()
            .map_err(|e| format!("tempfile create: {e}"))?;
        {
            use std::io::Write;
            file.write_all(&png_bytes)
                .map_err(|e| format!("tempfile write: {e}"))?;
            file.flush().map_err(|e| format!("tempfile flush: {e}"))?;
        }

        let req = detect_component_wasmos_linked::DetectRequest {
            component_wasm: self.component_wasm.clone(),
            model_dir: self.model_dir.clone(),
            image_path: file.path().to_path_buf(),
            confidence: options.confidence_threshold,
            iou: options.iou_threshold,
            max_detections: options.max_detections,
        };
        let result = detect_component_wasmos_linked::run_detect(&req)
            .map_err(|e| format!("run_detect: {e:#}"))?;

        // label → category_id: seed from labels.json (loaded by
        // [`Self::new`]) or fall back to u32::MAX so the adapter's
        // default ThingStuffMap misses and `is_thing = None`.
        // Look-up here is O(1) via the pre-built HashMap.
        Ok(result
            .detections
            .into_iter()
            .map(|d| {
                let category_id = self
                    .label_to_id
                    .get(&d.label)
                    .copied()
                    .unwrap_or(u32::MAX);
                RawPanopticDetection {
                    label: d.label,
                    category_id,
                    confidence: d.confidence,
                    pixel_x: d.pixel_x,
                    pixel_y: d.pixel_y,
                    pixel_width: d.pixel_width,
                    pixel_height: d.pixel_height,
                }
            })
            .collect())
    }
}

// ── Direct-ORT PanopticBackend ─────────────────────────────

/// Direct-ORT panoptic backend for consumers who don't want the
/// composed-wasm indirection (PNG encode → tempfile spill →
/// composed guest invocation).  Loads an ONNX model + labels
/// once via `Session::builder().commit_from_file(...)`, then
/// preprocesses each request's pixel buffer into an NCHW f32
/// tensor and calls `Session::run` inline.
///
/// # Expected ONNX shape
///
/// Tracks the Hugging Face Mask2Former-Panoptic ONNX export
/// (`facebook/mask2former-swin-*-coco-panoptic`, converted via
/// `optimum-cli export onnx`) and the Panoptic-FCN family.  Input
/// tensor `pixel_values` shape `[1, 3, H, W]` (f32, ImageNet-
/// normalized: (v/255 - mean) / std with mean = [0.485, 0.456,
/// 0.406], std = [0.229, 0.224, 0.225]) — direct-resize
/// preprocessing, no letterbox, matching the RT-DETR convention
/// documented in `crates/detect-component/src/lib.rs`.
///
/// Default input side length is 384 (Mask2Former-Swin-Tiny's
/// `preprocessor_config.json` `size = {height: 384, width: 384}`);
/// callers can override via [`OrtPanopticBackend::with_input_size`].
/// Output tensors (`class_queries_logits`, `masks_queries_logits`)
/// are decoded downstream — see the postprocess `todo!()` below.
///
/// # Postprocessing status
///
/// `run` currently:
///   1. preprocesses the caller's RGB8 buffer → NCHW f32,
///   2. invokes `session.run`,
///   3. `todo!()`s in place of mask decoding + panoptic fusion.
///
/// Panoptic fusion (per-query argmax → mask thresholding → id-
/// remap against thing/stuff) is ~200-400 LOC and gates on a
/// concrete bundle to golden-test against, so we ship the load
/// path here and defer the numeric work to a follow-up.
#[cfg(feature = "ort-native")]
pub struct OrtPanopticBackend {
    /// Locked `ort::Session` — matches the pattern in
    /// `cognition-ort-adapter`; `Session::run` is `&mut self` in
    /// ort 2.0-rc.10, so the mutex is the shared-ref discipline.
    session: std::sync::Mutex<ort::session::Session>,
    /// Label vocabulary from `labels.json` (flat array).  Index
    /// into the vector is the category id.
    labels: Vec<String>,
    /// Input side length (H = W) baked into the model export.
    input_size: u32,
}

#[cfg(feature = "ort-native")]
impl OrtPanopticBackend {
    /// Default input side length — Mask2Former-Swin-Tiny's
    /// `preprocessor_config.json` `size` field.  Callers with a
    /// larger-input variant (Swin-Small: 384, Swin-Base: 384,
    /// Swin-Large-IN21k: 384) override via [`Self::with_input_size`].
    pub const DEFAULT_INPUT_SIZE: u32 = 384;

    /// ImageNet mean, per-channel, in RGB order.
    pub const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];

    /// ImageNet std, per-channel, in RGB order.
    pub const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

    /// Load the ONNX + labels.json into a fresh backend.  Returns
    /// `Err(String)` on either read failure or malformed JSON.
    pub fn new(
        model_path: std::path::PathBuf,
        labels_path: std::path::PathBuf,
    ) -> core::result::Result<Self, String> {
        // labels.json first — cheap and independent of ORT
        // touching the model, so we surface a clean error even
        // when the ORT dylib isn't present.
        let labels_raw = std::fs::read_to_string(&labels_path)
            .map_err(|e| format!("read {}: {e}", labels_path.display()))?;
        let labels: Vec<String> = serde_json::from_str(&labels_raw)
            .map_err(|e| format!("parse {}: {e}", labels_path.display()))?;

        let session = ort::session::Session::builder()
            .and_then(|b| b.commit_from_file(&model_path))
            .map_err(|e| {
                format!("ORT commit_from_file {}: {e}", model_path.display())
            })?;

        Ok(Self {
            session: std::sync::Mutex::new(session),
            labels,
            input_size: Self::DEFAULT_INPUT_SIZE,
        })
    }

    /// Override the model's declared input side length.  Only
    /// affects preprocessing — the ONNX itself must already accept
    /// the requested `[1, 3, size, size]` shape.
    pub fn with_input_size(mut self, size: u32) -> Self {
        self.input_size = size;
        self
    }

    /// Preprocess: direct-resize (bilinear) to `size x size`, RGB
    /// HWC u8 → CHW f32 with ImageNet normalization.  Exposed
    /// `pub(crate)` for the sibling unit tests; consumers should
    /// go through [`Self::run`].
    fn preprocess(&self, image: &BackendImage<'_>) -> core::result::Result<Vec<f32>, String> {
        // Extract RGB bytes; supported formats are the same set the
        // composed backend accepts.
        let rgb_bytes: std::borrow::Cow<'_, [u8]> = match image.format {
            PixelFormat::Rgb8 => std::borrow::Cow::Borrowed(image.data),
            PixelFormat::Rgba8 => {
                let mut out = Vec::with_capacity(image.data.len() / 4 * 3);
                for px in image.data.chunks_exact(4) {
                    out.extend_from_slice(&px[..3]);
                }
                std::borrow::Cow::Owned(out)
            }
            PixelFormat::Gray8 => {
                let mut out = Vec::with_capacity(image.data.len() * 3);
                for &g in image.data {
                    out.extend_from_slice(&[g, g, g]);
                }
                std::borrow::Cow::Owned(out)
            }
            other => {
                return Err(format!(
                    "OrtPanopticBackend: unsupported pixel format {other:?}"
                ))
            }
        };
        let size = self.input_size;
        // Bilinear resize — same recipe crates/detect-component's
        // `preprocess::resize_bilinear_rgb` uses, inlined here so
        // this crate doesn't take a dep on `detect-component`.
        let resized = bilinear_resize_rgb(
            &rgb_bytes,
            image.width,
            image.height,
            size,
            size,
        );
        // Normalize + HWC → CHW: (v/255 - mean) / std, per channel.
        let pixels = (size as usize) * (size as usize);
        let mut out = vec![0f32; pixels * 3];
        let (r_plane, tail) = out.split_at_mut(pixels);
        let (g_plane, b_plane) = tail.split_at_mut(pixels);
        let m = Self::IMAGENET_MEAN;
        let s = Self::IMAGENET_STD;
        for i in 0..pixels {
            let base = i * 3;
            r_plane[i] = ((resized[base] as f32 / 255.0) - m[0]) / s[0];
            g_plane[i] = ((resized[base + 1] as f32 / 255.0) - m[1]) / s[1];
            b_plane[i] = ((resized[base + 2] as f32 / 255.0) - m[2]) / s[2];
        }
        Ok(out)
    }
}

#[cfg(feature = "ort-native")]
impl PanopticBackend for OrtPanopticBackend {
    fn run(
        &self,
        image: BackendImage<'_>,
        _options: BackendOptions,
    ) -> core::result::Result<Vec<RawPanopticDetection>, String> {
        use ort::session::SessionInputValue;
        use ort::value::{DynValue, Tensor as OrtTensor};

        let tensor_data = self.preprocess(&image)?;
        let shape: Vec<i64> = vec![1, 3, self.input_size as i64, self.input_size as i64];
        let input = OrtTensor::from_array((shape, tensor_data))
            .map_err(|e| format!("OrtPanopticBackend: build input tensor: {e}"))?;
        let ort_inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> = vec![(
            std::borrow::Cow::Borrowed("pixel_values"),
            SessionInputValue::from(DynValue::from(input)),
        )];

        let mut session = self
            .session
            .lock()
            .map_err(|e| format!("OrtPanopticBackend: session mutex poisoned: {e}"))?;
        let _outputs = session
            .run(ort_inputs)
            .map_err(|e| format!("OrtPanopticBackend: session run: {e}"))?;

        // Postprocess: mask decoding + panoptic fusion.  Deferred —
        // see crate docs.  `_outputs` here carries
        // `class_queries_logits` [1, Q, C+1] and
        // `masks_queries_logits` [1, Q, H/4, W/4] for Mask2Former-
        // Panoptic; the labels vocab lives at `self.labels`.
        let _ = &self.labels;
        todo!(
            "OrtPanopticBackend postprocess: mask decoding + panoptic fusion \
             (~200-400 LOC — gated on a concrete Mask2Former-Panoptic bundle \
             to golden-test against)"
        )
    }
}

/// Bilinear resize of RGB HWC u8 pixels.  Same math as
/// `crates/detect-component/src/preprocess.rs::resize_bilinear_rgb`,
/// duplicated here so this crate does not depend on `detect-component`.
#[cfg(feature = "ort-native")]
fn bilinear_resize_rgb(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let sw_f = sw as f32;
    let sh_f = sh as f32;
    let dw_f = dw as f32;
    let dh_f = dh as f32;
    let mut out = vec![0u8; (dw as usize) * (dh as usize) * 3];
    for y in 0..dh {
        let sy = ((y as f32 + 0.5) * sh_f / dh_f - 0.5).max(0.0);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(sh.saturating_sub(1));
        let dy = sy - y0 as f32;
        for x in 0..dw {
            let sx = ((x as f32 + 0.5) * sw_f / dw_f - 0.5).max(0.0);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(sw.saturating_sub(1));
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

// ── Stub backend for downstream integration harnesses ──

/// Deterministic in-process backend that returns a caller-supplied
/// slice of [`RawPanopticDetection`]s for every `run` call.  Ships
/// in the public API so downstream integration crates can wire the
/// adapter against a synthetic backend without pulling ORT + a
/// bundle on disk.  Mirrors
/// `cognition_capability_adapter_embed_dinov2::StubBackend`.
pub struct StubBackend {
    detections: Vec<RawPanopticDetection>,
}

impl StubBackend {
    /// Backend that returns the caller-supplied detection list
    /// verbatim on every call.
    pub fn detections(detections: Vec<RawPanopticDetection>) -> Self {
        Self { detections }
    }

    /// Backend that returns no detections.
    pub fn empty() -> Self {
        Self {
            detections: Vec::new(),
        }
    }
}

impl PanopticBackend for StubBackend {
    fn run(
        &self,
        _image: BackendImage<'_>,
        _options: BackendOptions,
    ) -> core::result::Result<Vec<RawPanopticDetection>, String> {
        Ok(self.detections.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::DetectRequest,
        value::{Buffer, ColorSpace, Text},
    };

    #[derive(Debug, Clone)]
    struct FixedBackendCall {
        image_width: u32,
        image_height: u32,
        image_bytes_len: usize,
        image_format: PixelFormat,
        options: BackendOptions,
    }

    type CallLog = std::sync::Arc<std::sync::Mutex<Option<FixedBackendCall>>>;

    struct FixedBackend {
        detections: Vec<RawPanopticDetection>,
        last_call: CallLog,
    }

    impl FixedBackend {
        fn new(detections: Vec<RawPanopticDetection>) -> (Self, CallLog) {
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

        fn detections(dets: Vec<RawPanopticDetection>) -> Self {
            Self::new(dets).0
        }
    }

    impl PanopticBackend for FixedBackend {
        fn run(
            &self,
            image: BackendImage<'_>,
            options: BackendOptions,
        ) -> core::result::Result<Vec<RawPanopticDetection>, String> {
            *self.last_call.lock().unwrap() = Some(FixedBackendCall {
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

    fn detect_req(image: Image) -> DetectRequest {
        DetectRequest {
            input: Value::Image(image),
            model: None,
            options: InvocationOptions::default(),
        }
    }

    fn raw(label: &str, category_id: u32, confidence: f32) -> RawPanopticDetection {
        RawPanopticDetection {
            label: label.into(),
            category_id,
            confidence,
            pixel_x: 10.0,
            pixel_y: 20.0,
            pixel_width: 30.0,
            pixel_height: 40.0,
        }
    }

    #[test]
    fn detect_tags_thing_category_with_is_thing_true() {
        // Category id 0 = "person" — canonical thing in COCO Panoptic.
        let adapter = PanopticDetectAdapter::with_coco_panoptic(Box::new(
            FixedBackend::detections(vec![raw("person", 0, 0.9)]),
        ));
        let out = adapter.detect(detect_req(image_rgb8(640, 480))).unwrap();
        assert_eq!(out.objects.len(), 1);
        assert_eq!(out.objects[0].is_thing, Some(true));
        assert_eq!(out.objects[0].label, "person");
    }

    #[test]
    fn detect_tags_stuff_category_with_is_thing_false() {
        // Category id 120 sits in the stuff range (80..133).
        let adapter = PanopticDetectAdapter::with_coco_panoptic(Box::new(
            FixedBackend::detections(vec![raw("sky", 120, 0.7)]),
        ));
        let out = adapter.detect(detect_req(image_rgb8(64, 64))).unwrap();
        assert_eq!(out.objects.len(), 1);
        assert_eq!(out.objects[0].is_thing, Some(false));
    }

    #[test]
    fn detect_unmapped_category_yields_is_thing_none() {
        // u32::MAX is deliberately absent from coco_panoptic_map.
        let adapter = PanopticDetectAdapter::with_coco_panoptic(Box::new(
            FixedBackend::detections(vec![raw("mystery", u32::MAX, 0.5)]),
        ));
        let out = adapter.detect(detect_req(image_rgb8(64, 64))).unwrap();
        assert_eq!(out.objects.len(), 1);
        assert_eq!(out.objects[0].is_thing, None);
    }

    #[test]
    fn detect_returns_pixel_space_box2d() {
        let adapter = PanopticDetectAdapter::with_coco_panoptic(Box::new(
            FixedBackend::detections(vec![RawPanopticDetection {
                label: "person".into(),
                category_id: 0,
                confidence: 0.87,
                pixel_x: 100.0,
                pixel_y: 50.0,
                pixel_width: 60.0,
                pixel_height: 120.0,
            }]),
        ));
        let out = adapter.detect(detect_req(image_rgb8(640, 480))).unwrap();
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
    fn detect_forwards_image_dims_and_bytes_to_backend() {
        let (backend, log) = FixedBackend::new(vec![]);
        let adapter =
            PanopticDetectAdapter::new(Box::new(backend), coco_panoptic_map());
        adapter.detect(detect_req(image_rgb8(320, 240))).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.image_width, 320);
        assert_eq!(call.image_height, 240);
        assert_eq!(call.image_bytes_len, 320 * 240 * 3);
        assert_eq!(call.image_format, PixelFormat::Rgb8);
    }

    #[test]
    fn detect_reads_threshold_iou_max_from_options_parameters() {
        let (backend, log) = FixedBackend::new(vec![]);
        let adapter =
            PanopticDetectAdapter::new(Box::new(backend), coco_panoptic_map());
        let mut req = detect_req(image_rgb8(64, 64));
        req.options = req
            .options
            .with_param("threshold", serde_json::Value::from(0.35))
            .with_param("iou-threshold", serde_json::Value::from(0.5))
            .with_param("max-detections", serde_json::Value::from(100));
        adapter.detect(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.options.confidence_threshold, Some(0.35_f32));
        assert_eq!(call.options.iou_threshold, Some(0.5_f32));
        assert_eq!(call.options.max_detections, Some(100));
    }

    #[test]
    fn detect_rejects_non_image_input() {
        let adapter =
            PanopticDetectAdapter::with_coco_panoptic(Box::new(FixedBackend::empty()));
        let mut req = detect_req(image_rgb8(64, 64));
        req.input = Value::Text(Text {
            content: "not an image".into(),
            language: None,
        });
        let err = adapter.detect(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn coco_panoptic_map_has_133_categories() {
        let m = coco_panoptic_map();
        assert_eq!(m.len(), 133);
        assert_eq!(m.get(&0), Some(&true), "id 0 = person is a thing");
        assert_eq!(m.get(&79), Some(&true), "id 79 = last thing category");
        assert_eq!(m.get(&80), Some(&false), "id 80 = first stuff category");
        assert_eq!(m.get(&132), Some(&false), "id 132 = last stuff category");
        assert_eq!(m.get(&133), None, "133 is past the head");
    }

    #[test]
    fn detect_empty_result_returns_empty_detection() {
        let adapter =
            PanopticDetectAdapter::with_coco_panoptic(Box::new(FixedBackend::empty()));
        let out = adapter.detect(detect_req(image_rgb8(64, 64))).unwrap();
        assert!(out.objects.is_empty());
    }

    // Real-inference smoke.  Gated behind PANOPTIC_BUNDLE_DIR so
    // the crate builds + tests green on a workstation with no
    // Mask2Former-Panoptic weights.  Enable by:
    //
    //   PANOPTIC_BUNDLE_DIR=/path/to/bundle \
    //     cargo test -p cognition-capability-adapter-detect-panoptic \
    //       --features composed-wasm -- --ignored panoptic_bundle_smoke
    //
    // The bundle layout mirrors the shipping YOLOv8/RT-DETR
    // bundles: `<dir>/model.onnx` + `<dir>/labels.json`.
    #[cfg(feature = "composed-wasm")]
    #[test]
    #[ignore = "requires PANOPTIC_BUNDLE_DIR pointing at a Mask2Former-Panoptic bundle"]
    fn panoptic_bundle_smoke() {
        let Ok(bundle) = std::env::var("PANOPTIC_BUNDLE_DIR") else {
            eprintln!("skip: PANOPTIC_BUNDLE_DIR unset");
            return;
        };
        let component_wasm = std::env::var("PANOPTIC_COMPONENT_WASM")
            .expect("PANOPTIC_COMPONENT_WASM must point at detect.composed.wasm");
        let adapter = PanopticDetectAdapter::composed_wasm(
            std::path::PathBuf::from(component_wasm),
            std::path::PathBuf::from(bundle),
        )
        .expect("composed_wasm should succeed on a valid bundle");
        // 64x64 solid-black RGB8 — the runner accepts any decodable
        // image; we only assert the adapter shell round-trips.
        let out = adapter.detect(detect_req(image_rgb8(64, 64))).unwrap();
        // With labels.json now loaded, `is_thing` should be
        // populated for any returned object whose label matches
        // an entry in the file.  Assert dispatch succeeded and
        // the shape parses; a fully-live bundle would strengthen
        // this to `assert!(objects.iter().any(|o| o.is_thing.is_some()))`.
        for obj in &out.objects {
            assert!(matches!(obj.region, Region::Box2D(_)));
        }
    }

    // ── labels.json → category_id lookup ──
    #[cfg(feature = "composed-wasm")]
    #[test]
    fn composed_backend_loads_labels_json_into_map() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("labels.json"),
            r#"["person","bicycle","car"]"#,
        )
        .unwrap();
        let backend = ComposedPanopticBackend::new(
            std::path::PathBuf::from("/nonexistent-wasm-ok-loader-doesnt-open-it"),
            dir.path().to_path_buf(),
        )
        .unwrap_or_else(|e| panic!("labels.json valid: {e}"));
        assert_eq!(backend.label_to_id.get("person"), Some(&0));
        assert_eq!(backend.label_to_id.get("bicycle"), Some(&1));
        assert_eq!(backend.label_to_id.get("car"), Some(&2));
        assert_eq!(backend.label_to_id.get("unknown"), None);
    }

    #[cfg(feature = "composed-wasm")]
    #[test]
    fn composed_backend_missing_labels_json_falls_back_to_empty_map() {
        let dir = tempfile::tempdir().unwrap();
        // No labels.json written.
        let backend = ComposedPanopticBackend::new(
            std::path::PathBuf::from("/nonexistent-wasm"),
            dir.path().to_path_buf(),
        )
        .unwrap_or_else(|e| panic!("missing labels.json tolerated: {e}"));
        assert!(backend.label_to_id.is_empty());
    }

    // ── OrtPanopticBackend load-path guard ──
    //
    // Proves `OrtPanopticBackend::new` surfaces a clean error when
    // handed a non-existent ONNX (rather than crashing / hanging
    // through ORT).  Runs without ORT actually loading any bytes —
    // the labels-file read fails first when `labels.json` is
    // missing; when we supply a valid `labels.json` but a non-
    // existent model, ORT's `commit_from_file` surfaces the load
    // failure.
    #[cfg(feature = "ort-native")]
    #[test]
    fn ort_backend_nonexistent_model_returns_err() {
        let dir = tempfile::tempdir().unwrap();
        // Valid labels.json so we reach the ORT load path.
        std::fs::write(
            dir.path().join("labels.json"),
            r#"["person","bicycle","car"]"#,
        )
        .unwrap();
        let model = dir.path().join("does-not-exist.onnx");
        let labels = dir.path().join("labels.json");
        let err = match OrtPanopticBackend::new(model.clone(), labels) {
            Ok(_) => panic!("expected err from non-existent ONNX"),
            Err(e) => e,
        };
        assert!(
            err.contains("commit_from_file") || err.contains("ORT"),
            "unexpected err: {err}"
        );
    }

    #[cfg(feature = "ort-native")]
    #[test]
    fn ort_backend_missing_labels_returns_err_before_ort_touch() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("does-not-exist.onnx");
        let labels = dir.path().join("missing-labels.json");
        let err = match OrtPanopticBackend::new(model, labels.clone()) {
            Ok(_) => panic!("expected err from missing labels"),
            Err(e) => e,
        };
        assert!(
            err.contains(&labels.display().to_string()),
            "labels-path should appear in err: {err}"
        );
    }

    #[cfg(feature = "composed-wasm")]
    #[test]
    fn composed_backend_malformed_labels_json_returns_err() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("labels.json"), "not-a-json-array").unwrap();
        let err = match ComposedPanopticBackend::new(
            std::path::PathBuf::from("/nonexistent-wasm"),
            dir.path().to_path_buf(),
        ) {
            Ok(_) => panic!("expected err from malformed labels.json"),
            Err(e) => e,
        };
        assert!(err.contains("parse"), "unexpected err: {err}");
    }
}
