//! Fourth in-tree implementer of [`Cognition::classify`] —
//! dispatches Rgb8 image inputs through the shipped wasi-nn image
//! classify lane via [`cognition_vit_runner::Runner::classify`].
//!
//! # Shape
//!
//! Same pluggable-backend + adapter-shell pattern as the earlier
//! adapters.  The default backend expects raw Rgb8 pixel bytes,
//! converts them to f32 CHW with optional ImageNet mean/std
//! normalization, and dispatches through the ViT runner.
//! Callers whose model wants different preprocessing plug their
//! own [`ClassifyBackend`].

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::{
    request::ClassifyRequest,
    result::{ClassPrediction, Classification},
    value::{PixelFormat, Value},
    CapabilityError, Cognition, Result,
};

/// One classification score from a [`ClassifyBackend`] — the
/// numeric label id (into the adapter's label set) + a `[0.0,
/// 1.0]` confidence score.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawClassScore {
    /// Label id into the adapter's `labels` vec.
    pub label_id: u32,
    /// Confidence score.
    pub score: f32,
}

/// Options threaded from the adapter to the backend.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BackendOptions {
    /// Return the top-K scores.  `None` uses the backend's
    /// default (`cognition-vit-runner` typically returns 5).
    pub top_k: Option<u32>,
}

/// Zero-copy view of the caller-supplied Rgb8 image.
#[derive(Debug, Clone, Copy)]
pub struct BackendImage<'a> {
    /// Raw pixel bytes, row-major, Rgb8 layout, no padding.
    pub pixels: &'a [u8],
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// The concrete classification substrate behind
/// [`WasiNnClassifyAdapter`].  Extracted as a trait so unit tests
/// can drive the type-marshalling paths without a real wasi-nn
/// runner + model bundle on disk.
pub trait ClassifyBackend: Send + Sync {
    /// Run classification.  The adapter guarantees `image.pixels.len()
    /// == image.width * image.height * 3`.  Backends receive raw
    /// bytes rather than pre-normalized floats so each backend can
    /// choose its own preprocessing (ImageNet mean/std, model-
    /// specific z-score, etc.).
    fn run(
        &self,
        image: BackendImage<'_>,
        options: BackendOptions,
    ) -> core::result::Result<Vec<RawClassScore>, String>;
}

/// Adapter that implements [`Cognition::classify`] via a
/// pluggable [`ClassifyBackend`] + a caller-supplied label set.
pub struct WasiNnClassifyAdapter {
    backend: Box<dyn ClassifyBackend>,
    /// Label id → human-readable label mapping.  Empty means the
    /// adapter emits synthetic `"class-{id}"` labels — useful for
    /// smoke tests before a real label file is wired up.
    labels: Vec<String>,
}

impl WasiNnClassifyAdapter {
    /// Construct the adapter from a caller-supplied backend + a
    /// label set (index into this vec = label id).
    pub fn new(backend: Box<dyn ClassifyBackend>, labels: Vec<String>) -> Self {
        Self { backend, labels }
    }

    /// Convenience constructor for the default wasi-nn backend.
    /// Feature-gated on `wasi-nn` (default-on).
    ///
    /// `component_wasm` is the compiled classify guest (e.g.
    /// `cognition-vit-component-ort`); `model_dir` is the
    /// directory the guest preopens as `/models/vit`.
    #[cfg(feature = "wasi-nn")]
    pub fn wasi_nn(
        component_wasm_bytes: &[u8],
        model_dir: std::path::PathBuf,
        labels: Vec<String>,
        preprocessing: PreprocessingConfig,
    ) -> core::result::Result<Self, String> {
        let backend = WasiNnClassifyBackend::from_wasm_bytes(
            component_wasm_bytes,
            model_dir,
            preprocessing,
        )?;
        Ok(Self::new(Box::new(backend), labels))
    }

    /// The label set this adapter maps label ids into.
    pub fn labels(&self) -> &[String] {
        &self.labels
    }
}

impl Cognition for WasiNnClassifyAdapter {
    fn classify(&self, req: ClassifyRequest) -> Result<Classification> {
        let image = match req.input {
            Value::Image(img) => img,
            other => {
                return Err(CapabilityError::InputMismatch(format!(
                    "classify requires Value::Image; got {:?}",
                    other.modality()
                )));
            }
        };

        if image.format != PixelFormat::Rgb8 {
            return Err(CapabilityError::InputMismatch(format!(
                "classify: pixel format {:?} not supported; \
                 this adapter accepts rgb8 only",
                image.format
            )));
        }

        let expected = (image.width as usize)
            .checked_mul(image.height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| {
                CapabilityError::InputMismatch(format!(
                    "classify: image dims {} x {} overflow usize",
                    image.width, image.height
                ))
            })?;
        let bytes = image.data.as_bytes().ok_or_else(|| {
            CapabilityError::InputMismatch(
                "classify: Buffer::External is not resolvable from the adapter — \
                 resolve via the runtime layer first"
                    .into(),
            )
        })?;
        if bytes.len() != expected {
            return Err(CapabilityError::InputMismatch(format!(
                "classify: image data length {} does not match \
                 width * height * 3 = {expected}",
                bytes.len()
            )));
        }

        let options = parse_backend_options(&req.options.parameters)?;
        let view = BackendImage {
            pixels: bytes,
            width: image.width,
            height: image.height,
        };
        let raw = self
            .backend
            .run(view, options)
            .map_err(CapabilityError::Runtime)?;

        let predictions = raw
            .into_iter()
            .map(|s| ClassPrediction {
                label: self
                    .labels
                    .get(s.label_id as usize)
                    .cloned()
                    .unwrap_or_else(|| format!("class-{}", s.label_id)),
                score: s.score,
            })
            .collect();
        Ok(Classification { predictions })
    }
}

fn parse_backend_options(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<BackendOptions> {
    Ok(BackendOptions {
        top_k: cognition_capability_adapter_core::parse_optional_u32(params, "top-k")?,
    })
}

// ── wasi-nn-backed ClassifyBackend ──────────────────────────

/// Preprocessing config the [`WasiNnClassifyBackend`] applies.
#[cfg(feature = "wasi-nn")]
#[derive(Debug, Clone, Copy)]
pub struct PreprocessingConfig {
    /// Per-channel mean subtracted after `/255.0` scaling.
    /// Defaults to ImageNet: `[0.485, 0.456, 0.406]`.
    pub mean: [f32; 3],
    /// Per-channel std divided after mean subtraction.  Defaults
    /// to ImageNet: `[0.229, 0.224, 0.225]`.
    pub std: [f32; 3],
    /// Layout of the emitted float buffer.  `Chw` (default) is
    /// what the shipped ViT guest expects; `Hwc` is available as
    /// an escape hatch for guests wired differently.
    pub layout: TensorLayout,
}

/// Output pixel-buffer layout the backend produces.
#[cfg(feature = "wasi-nn")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TensorLayout {
    /// Channels first: `[C, H, W]` flat.  Standard for ONNX ViT
    /// classifiers.
    Chw,
    /// Channels last: `[H, W, C]` flat.  Matches the raw pixel
    /// layout — some TFLite classifiers want this.
    Hwc,
}

#[cfg(feature = "wasi-nn")]
impl Default for PreprocessingConfig {
    fn default() -> Self {
        Self {
            mean: [0.485, 0.456, 0.406],
            std: [0.229, 0.224, 0.225],
            layout: TensorLayout::Chw,
        }
    }
}

/// Default backend — wraps
/// [`cognition_vit_runner::Runner::classify`].  Feature-gated on
/// `wasi-nn` (default-on).
#[cfg(feature = "wasi-nn")]
pub struct WasiNnClassifyBackend {
    runner: cognition_vit_runner::Runner,
    preprocessing: PreprocessingConfig,
}

#[cfg(feature = "wasi-nn")]
impl WasiNnClassifyBackend {
    /// Build the backend from a classify component wasm blob +
    /// a model directory the guest preopens as `/models/vit`.
    pub fn from_wasm_bytes(
        wasm_bytes: &[u8],
        model_dir: std::path::PathBuf,
        preprocessing: PreprocessingConfig,
    ) -> core::result::Result<Self, String> {
        let runner = cognition_vit_runner::Runner::from_bytes(wasm_bytes)
            .map_err(|e| format!("vit runner: {e:#}"))?
            .with_model_dir(model_dir);
        Ok(Self {
            runner,
            preprocessing,
        })
    }
}

#[cfg(feature = "wasi-nn")]
impl ClassifyBackend for WasiNnClassifyBackend {
    fn run(
        &self,
        image: BackendImage<'_>,
        options: BackendOptions,
    ) -> core::result::Result<Vec<RawClassScore>, String> {
        let hw = (image.width as usize) * (image.height as usize);
        let mut floats = vec![0.0f32; hw * 3];
        let mean = self.preprocessing.mean;
        let std = self.preprocessing.std;
        match self.preprocessing.layout {
            TensorLayout::Chw => {
                for i in 0..hw {
                    for c in 0..3 {
                        let byte = image.pixels[i * 3 + c] as f32 / 255.0;
                        floats[c * hw + i] = (byte - mean[c]) / std[c];
                    }
                }
            }
            TensorLayout::Hwc => {
                for i in 0..hw {
                    for c in 0..3 {
                        let byte = image.pixels[i * 3 + c] as f32 / 255.0;
                        floats[i * 3 + c] = (byte - mean[c]) / std[c];
                    }
                }
            }
        }
        let scores = self
            .runner
            .classify(floats, image.height, image.width, options.top_k)
            .map_err(|e| format!("runner.classify: {e:#}"))?;
        Ok(scores
            .into_iter()
            .map(|s| RawClassScore {
                label_id: s.label_id,
                score: s.score,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::EmbedRequest,
        value::{Buffer, ColorSpace, Image, Text},
    };

    #[derive(Debug, Clone)]
    struct FixedCall {
        width: u32,
        height: u32,
        pixels_len: usize,
        options: BackendOptions,
    }

    type CallLog = std::sync::Arc<std::sync::Mutex<Option<FixedCall>>>;

    struct FixedBackend {
        scores: Vec<RawClassScore>,
        last_call: CallLog,
    }

    impl FixedBackend {
        fn new(scores: Vec<RawClassScore>) -> (Self, CallLog) {
            let log: CallLog = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                Self {
                    scores,
                    last_call: log.clone(),
                },
                log,
            )
        }

        fn just(scores: Vec<RawClassScore>) -> Self {
            Self::new(scores).0
        }

        fn empty() -> Self {
            Self::new(vec![]).0
        }
    }

    impl ClassifyBackend for FixedBackend {
        fn run(
            &self,
            image: BackendImage<'_>,
            options: BackendOptions,
        ) -> core::result::Result<Vec<RawClassScore>, String> {
            *self.last_call.lock().unwrap() = Some(FixedCall {
                width: image.width,
                height: image.height,
                pixels_len: image.pixels.len(),
                options,
            });
            Ok(self.scores.clone())
        }
    }

    fn image_rgb8(w: u32, h: u32) -> Image {
        Image {
            data: Buffer::from_vec(vec![0u8; (w * h * 3) as usize]),
            format: PixelFormat::Rgb8,
            width: w,
            height: h,
            channels: 3,
            color_space: ColorSpace::SRgb,
        }
    }

    fn classify_req(img: Image) -> ClassifyRequest {
        ClassifyRequest {
            input: Value::Image(img),
            model: None,
            options: InvocationOptions::default(),
        }
    }

    #[test]
    fn classify_uses_supplied_label_set() {
        let adapter = WasiNnClassifyAdapter::new(
            Box::new(FixedBackend::just(vec![
                RawClassScore {
                    label_id: 0,
                    score: 0.7,
                },
                RawClassScore {
                    label_id: 2,
                    score: 0.3,
                },
            ])),
            vec!["cat".into(), "dog".into(), "fish".into()],
        );
        let out = adapter.classify(classify_req(image_rgb8(64, 64))).unwrap();
        assert_eq!(out.predictions.len(), 2);
        assert_eq!(out.predictions[0].label, "cat");
        assert_eq!(out.predictions[0].score, 0.7);
        assert_eq!(out.predictions[1].label, "fish");
    }

    #[test]
    fn classify_falls_back_to_synthetic_label_when_id_out_of_range() {
        let adapter = WasiNnClassifyAdapter::new(
            Box::new(FixedBackend::just(vec![RawClassScore {
                label_id: 999,
                score: 0.9,
            }])),
            vec!["cat".into(), "dog".into()],
        );
        let out = adapter.classify(classify_req(image_rgb8(64, 64))).unwrap();
        assert_eq!(out.predictions[0].label, "class-999");
    }

    #[test]
    fn classify_forwards_dims_and_bytes_to_backend() {
        let (backend, log) = FixedBackend::new(vec![]);
        let adapter = WasiNnClassifyAdapter::new(Box::new(backend), vec![]);
        adapter.classify(classify_req(image_rgb8(224, 224))).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.width, 224);
        assert_eq!(call.height, 224);
        assert_eq!(call.pixels_len, 224 * 224 * 3);
    }

    #[test]
    fn classify_reads_top_k_from_options_parameters() {
        let (backend, log) = FixedBackend::new(vec![]);
        let adapter = WasiNnClassifyAdapter::new(Box::new(backend), vec![]);
        let mut req = classify_req(image_rgb8(224, 224));
        req.options = req.options.with_param("top-k", serde_json::Value::from(10));
        adapter.classify(req).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.options.top_k, Some(10));
    }

    #[test]
    fn classify_default_top_k_is_none() {
        let (backend, log) = FixedBackend::new(vec![]);
        let adapter = WasiNnClassifyAdapter::new(Box::new(backend), vec![]);
        adapter.classify(classify_req(image_rgb8(64, 64))).unwrap();
        let call = log.lock().unwrap().clone().unwrap();
        assert_eq!(call.options.top_k, None);
    }

    #[test]
    fn classify_rejects_non_image_input() {
        let adapter =
            WasiNnClassifyAdapter::new(Box::new(FixedBackend::empty()), vec![]);
        let mut req = classify_req(image_rgb8(64, 64));
        req.input = Value::Text(Text {
            content: "not an image".into(),
            language: None,
        });
        let err = adapter.classify(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn classify_rejects_non_rgb8_pixel_format() {
        let adapter =
            WasiNnClassifyAdapter::new(Box::new(FixedBackend::empty()), vec![]);
        let mut img = image_rgb8(64, 64);
        img.format = PixelFormat::Rgba8;
        img.data = Buffer::from_vec(vec![0u8; 64 * 64 * 4]);
        img.channels = 4;
        let err = adapter.classify(classify_req(img)).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn classify_rejects_wrong_buffer_length() {
        let adapter =
            WasiNnClassifyAdapter::new(Box::new(FixedBackend::empty()), vec![]);
        let mut img = image_rgb8(64, 64);
        img.data = Buffer::from_vec(vec![0u8; 16]);
        let err = adapter.classify(classify_req(img)).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn classify_rejects_external_buffer() {
        let adapter =
            WasiNnClassifyAdapter::new(Box::new(FixedBackend::empty()), vec![]);
        let mut img = image_rgb8(64, 64);
        img.data = Buffer::External("shm:cog-42".into());
        let err = adapter.classify(classify_req(img)).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn classify_rejects_bad_top_k_type() {
        let adapter =
            WasiNnClassifyAdapter::new(Box::new(FixedBackend::empty()), vec![]);
        let mut req = classify_req(image_rgb8(64, 64));
        req.options = req
            .options
            .with_param("top-k", serde_json::Value::String("ten".into()));
        let err = adapter.classify(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn classify_backend_error_becomes_capability_runtime_error() {
        struct FailingBackend;
        impl ClassifyBackend for FailingBackend {
            fn run(
                &self,
                _image: BackendImage<'_>,
                _options: BackendOptions,
            ) -> core::result::Result<Vec<RawClassScore>, String> {
                Err("simulated failure".into())
            }
        }
        let adapter = WasiNnClassifyAdapter::new(Box::new(FailingBackend), vec![]);
        let err = adapter.classify(classify_req(image_rgb8(64, 64))).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("simulated failure"), "got {msg}")
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn other_operations_still_return_no_match() {
        let adapter =
            WasiNnClassifyAdapter::new(Box::new(FixedBackend::empty()), vec![]);
        let err = adapter
            .embed(EmbedRequest {
                input: Value::Text(Text {
                    content: "x".into(),
                    language: None,
                }),
                model: None,
                options: InvocationOptions::default(),
                space: None,
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
    }
}
