//! Third in-tree implementer of [`Cognition::detect`] — dispatches
//! image inputs through the composed-wasm detect pipeline
//! (`detect-component-wasmos-linked::run_detect`) that runs the
//! model on ORT under wasmos-runtime-select.
//!
//! # Shape
//!
//! Same pluggable-backend + adapter-shell pattern as the two
//! embed adapter siblings.  Consumers construct a
//! [`ComposedDetectAdapter`] pointing at the composed wasm +
//! model bundle on disk, then call
//! [`Cognition::detect`](cognition_capability_api::Cognition::detect).
//!
//! ```no_run
//! use std::path::PathBuf;
//! use cognition_capability_adapter_detect_composed::ComposedDetectAdapter;
//! use cognition_capability_api::prelude::*;
//!
//! # #[cfg(feature = "composed-wasm")]
//! # {
//! let adapter = ComposedDetectAdapter::composed_wasm(
//!     PathBuf::from("target/wasm32-wasip1/release/detect.composed.wasm"),
//!     PathBuf::from("/path/to/yolov8n-bundle"),
//! );
//! # }
//! ```
//!
//! # Value::Image handling
//!
//! Cognition's `Value::Image` carries raw pixel bytes plus a
//! [`PixelFormat`](cognition_capability_api::value::PixelFormat)
//! and dimensions.  The composed detect runner wants **encoded**
//! image bytes (JPEG/PNG/WebP) at a filesystem path.  The default
//! backend PNG-encodes the raw pixels on the fly (via the `image`
//! crate), spills them to a [`NamedTempFile`], calls `run_detect`
//! at that path, and drops the temp file when the request
//! completes.  Consumers whose input is already an encoded PNG
//! or JPEG file plug their own [`DetectBackend`] to skip the
//! re-encode.
//!
//! # Coordinate system
//!
//! Cognition's `Box2D` is in **source-image pixel coordinates**
//! (spec §6); the runner returns normalized `[0.0, 1.0]` xywh but
//! also supplies pixel-space equivalents from its own image-header
//! parse.  The adapter uses the pixel-space fields directly so
//! callers can slice the source pixels with the returned box
//! without recomputing.
//!
//! # Invariants enforced
//!
//! * Non-[`Value::Image`] input → [`CapabilityError::InputMismatch`].
//! * `Value::Image` with a pixel format the encoder can't emit as
//!   PNG (e.g. `Gray16`, `Rgb32F` — currently supported: `Rgb8`,
//!   `Rgba8`, `Gray8`) → [`CapabilityError::InputMismatch`].
//! * Backend runtime failure → [`CapabilityError::Runtime`].
//! * `options.parameters["threshold"]` / `["iou-threshold"]` /
//!   `["max-detections"]` type errors →
//!   [`CapabilityError::InputMismatch`].

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::{
    request::DetectRequest,
    result::{Box2D, DetectedObject, Detection, Region},
    value::{Image, PixelFormat, Value},
    CapabilityError, Cognition, Result,
};

/// One raw detection returned by a [`DetectBackend`].  All fields
/// in source-image pixel coordinates; the adapter converts to
/// [`Region::Box2D`] at result-assembly time.
#[derive(Debug, Clone, PartialEq)]
pub struct RawDetection {
    /// Class label from the underlying model's label set.
    pub label: String,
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

/// Runner-side detection knobs — same shape as the composed
/// runner's `DetectionOptions`.  Adapter fills these from
/// `InvocationOptions.parameters`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BackendOptions {
    /// Score threshold (per-detection).  `None` uses the runner's
    /// documented default (~0.25 for the reference YOLOv8n
    /// bundle).
    pub confidence_threshold: Option<f32>,
    /// IOU threshold for non-max-suppression.  `None` uses the
    /// runner's default (~0.7).
    pub iou_threshold: Option<f32>,
    /// Cap on returned detections.  `None` uses the runner's
    /// default (~300).
    pub max_detections: Option<u32>,
}

/// The concrete detection substrate behind
/// [`ComposedDetectAdapter`].  Extracted as a trait so unit tests
/// can drive the type-marshalling + coordinate-space + parameter-
/// parsing paths without producing a composed wasm + model bundle
/// on disk.
pub trait DetectBackend: Send + Sync {
    /// Run detection on a raw pixel buffer.
    ///
    /// `image` carries the raw pixel data + declared `PixelFormat`
    /// + dimensions.  Backends re-encode / resize / normalize as
    /// their substrate requires; the adapter guarantees `data.len()
    /// == width * height * bytes_per_pixel(format)` for the
    /// supported formats.
    fn run(
        &self,
        image: BackendImage<'_>,
        options: BackendOptions,
    ) -> core::result::Result<Vec<RawDetection>, String>;
}

/// Zero-copy view of the caller-supplied image bytes handed to a
/// [`DetectBackend`].  The adapter owns the underlying storage; the
/// backend borrows for the duration of one `run` call.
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

/// Adapter that implements [`Cognition::detect`] via a pluggable
/// [`DetectBackend`].
pub struct ComposedDetectAdapter {
    backend: Box<dyn DetectBackend>,
}

impl ComposedDetectAdapter {
    /// Construct the adapter from a caller-supplied backend.
    pub fn new(backend: Box<dyn DetectBackend>) -> Self {
        Self { backend }
    }

    /// Convenience constructor for the default composed-wasm
    /// backend.  Feature-gated on `composed-wasm` (default-on).
    #[cfg(feature = "composed-wasm")]
    pub fn composed_wasm(
        component_wasm: std::path::PathBuf,
        model_dir: std::path::PathBuf,
    ) -> Self {
        Self::new(Box::new(ComposedDetectBackend {
            component_wasm,
            model_dir,
        }))
    }
}

impl Cognition for ComposedDetectAdapter {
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

        // Support the PNG-encodable pixel formats: 8-bit RGB /
        // RGBA / Gray.  Reject wider dtypes — the encoder can't
        // represent them, and the runner doesn't want them.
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
                is_thing: None,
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
        _ => return Ok(()), // rejected earlier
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

// ── Composed-wasm-backed DetectBackend ────────────────────────

/// Default backend — PNG-encodes the caller's raw pixel buffer,
/// spills it to a temp file, and hands the path to
/// `detect_component_wasmos_linked::run_detect`.  Every `run` call
/// creates + drops a fresh temp file; the composed component
/// itself is compiled fresh per call (that's a runner-side
/// property, not ours to change here).
#[cfg(feature = "composed-wasm")]
pub struct ComposedDetectBackend {
    /// Path to `detect.composed.wasm`.
    pub component_wasm: std::path::PathBuf,
    /// Directory the composed component preopens read-only at
    /// `/models` — the model bundle subdir lives inside.
    pub model_dir: std::path::PathBuf,
}

#[cfg(feature = "composed-wasm")]
impl DetectBackend for ComposedDetectBackend {
    fn run(
        &self,
        image: BackendImage<'_>,
        options: BackendOptions,
    ) -> core::result::Result<Vec<RawDetection>, String> {
        use ::image::ColorType;
        use ::image::ImageEncoder;
        use ::image::codecs::png::PngEncoder;

        // Encode raw pixels → PNG bytes.  Uses the `image` crate's
        // stateless PngEncoder to avoid pulling ImageBuffer's
        // sample-conversion path (we already have the right
        // layout).
        let color = match image.format {
            PixelFormat::Rgb8 => ColorType::Rgb8,
            PixelFormat::Rgba8 => ColorType::Rgba8,
            PixelFormat::Gray8 => ColorType::L8,
            other => return Err(format!("unsupported pixel format for PNG encode: {other:?}")),
        };
        let mut png_bytes = Vec::new();
        let encoder = PngEncoder::new(&mut png_bytes);
        encoder
            .write_image(image.data, image.width, image.height, color.into())
            .map_err(|e| format!("PNG encode: {e}"))?;

        // Spill to a NamedTempFile so we can hand a filesystem
        // path to `run_detect` (which does `std::fs::read` inside).
        let mut file = tempfile::Builder::new()
            .prefix("cognition-detect-")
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
        // NamedTempFile is dropped here — the file is removed.

        Ok(result
            .detections
            .into_iter()
            .map(|d| RawDetection {
                label: d.label,
                confidence: d.confidence,
                pixel_x: d.pixel_x,
                pixel_y: d.pixel_y,
                pixel_width: d.pixel_width,
                pixel_height: d.pixel_height,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{ClassifyRequest, DetectRequest},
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
        detections: Vec<RawDetection>,
        last_call: CallLog,
    }

    impl FixedBackend {
        fn new(detections: Vec<RawDetection>) -> (Self, CallLog) {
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

        fn detections(dets: Vec<RawDetection>) -> Self {
            Self::new(dets).0
        }
    }

    impl DetectBackend for FixedBackend {
        fn run(
            &self,
            image: BackendImage<'_>,
            options: BackendOptions,
        ) -> core::result::Result<Vec<RawDetection>, String> {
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

    #[test]
    fn detect_returns_detection_with_pixel_space_box2d() {
        let raw = RawDetection {
            label: "person".into(),
            confidence: 0.87,
            pixel_x: 100.0,
            pixel_y: 50.0,
            pixel_width: 60.0,
            pixel_height: 120.0,
        };
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::detections(vec![
            raw.clone(),
        ])));
        let out = adapter.detect(detect_req(image_rgb8(640, 480))).unwrap();
        assert_eq!(out.objects.len(), 1);
        assert_eq!(out.objects[0].label, "person");
        assert_eq!(out.objects[0].score, 0.87);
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
        let adapter = ComposedDetectAdapter::new(Box::new(backend));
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
        let adapter = ComposedDetectAdapter::new(Box::new(backend));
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
    fn detect_default_options_are_all_none() {
        let (backend, log) = FixedBackend::new(vec![]);
        let adapter = ComposedDetectAdapter::new(Box::new(backend));
        adapter.detect(detect_req(image_rgb8(64, 64))).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.options.confidence_threshold, None);
        assert_eq!(call.options.iou_threshold, None);
        assert_eq!(call.options.max_detections, None);
    }

    #[test]
    fn detect_rejects_non_image_input() {
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::empty()));
        let mut req = detect_req(image_rgb8(64, 64));
        req.input = Value::Text(Text {
            content: "not an image".into(),
            language: None,
        });
        let err = adapter.detect(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn detect_rejects_unsupported_pixel_format() {
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::empty()));
        let mut img = image_rgb8(64, 64);
        img.format = PixelFormat::Rgb32F;
        img.data = Buffer::from_vec(vec![0u8; 64 * 64 * 3 * 4]);
        img.channels = 3;
        let err = adapter.detect(detect_req(img)).unwrap_err();
        match err {
            CapabilityError::InputMismatch(msg) => {
                assert!(msg.contains("rgb32-f") || msg.contains("Rgb32F"), "got {msg}")
            }
            other => panic!("expected InputMismatch, got {other:?}"),
        }
    }

    #[test]
    fn detect_rejects_wrong_buffer_length() {
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::empty()));
        let mut img = image_rgb8(64, 64);
        img.data = Buffer::from_vec(vec![0u8; 16]); // way too small
        let err = adapter.detect(detect_req(img)).unwrap_err();
        match err {
            CapabilityError::InputMismatch(msg) => {
                assert!(msg.contains("does not match"), "got {msg}")
            }
            other => panic!("expected InputMismatch, got {other:?}"),
        }
    }

    #[test]
    fn detect_rejects_external_buffer() {
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::empty()));
        let mut img = image_rgb8(64, 64);
        img.data = Buffer::External("gpu:1/tensor-3".into());
        let err = adapter.detect(detect_req(img)).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn detect_rejects_bad_threshold_type() {
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::empty()));
        let mut req = detect_req(image_rgb8(64, 64));
        req.options = req
            .options
            .with_param("threshold", serde_json::Value::String("high".into()));
        let err = adapter.detect(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn detect_rejects_bad_max_detections_type() {
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::empty()));
        let mut req = detect_req(image_rgb8(64, 64));
        req.options = req
            .options
            .with_param("max-detections", serde_json::Value::from(-5));
        let err = adapter.detect(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn detect_backend_error_becomes_capability_runtime_error() {
        struct FailingBackend;
        impl DetectBackend for FailingBackend {
            fn run(
                &self,
                _image: BackendImage<'_>,
                _options: BackendOptions,
            ) -> core::result::Result<Vec<RawDetection>, String> {
                Err("simulated failure".into())
            }
        }
        let adapter = ComposedDetectAdapter::new(Box::new(FailingBackend));
        let err = adapter.detect(detect_req(image_rgb8(64, 64))).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("simulated failure"), "got {msg}")
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn detect_empty_result_returns_empty_detection() {
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::empty()));
        let out = adapter.detect(detect_req(image_rgb8(64, 64))).unwrap();
        assert!(out.objects.is_empty());
    }

    #[test]
    fn other_operations_still_return_no_match() {
        let adapter = ComposedDetectAdapter::new(Box::new(FixedBackend::empty()));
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
}
