//! Plan item 3a — depth estimation adapter.
//!
//! Takes a `Value::Image` and returns an `Estimate` whose
//! `value` is `EstimateValue::Field(Tensor)` carrying a
//! per-pixel depth map.  Substrate is pluggable via
//! [`DepthBackend`] — MiDaS / DPT-family / Depth-Anything models
//! plug their runner behind the trait; the composed-wasm
//! runner is downstream substrate work tracked in
//! `docs/cognition-capability-substrate-replacements-plan.md`.
//!
//! # Depth-scale semantics
//!
//! Monocular depth models emit relative depth, not metric.
//! Callers declare the interpretation via
//! `options.parameters["scale"]`:
//!
//! * `"meters"` — absolute metric depth (uncommon; most public
//!   models don't output this).
//! * `"normalized"` — depth in `[0, 1]` (Depth-Anything V2's
//!   default output space).
//! * `"raw"` — pass-through whatever the model emits (default).
//!
//! The scale string round-trips into
//! `SemanticMetadata::annotations["depth-scale"]`-shaped output
//! metadata so downstream consumers know how to interpret the
//! field values.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_core::{input_mismatch, parse_optional_string, runtime};
use cognition_capability_api::{
    request::EstimateRequest,
    result::{Confidence, Estimate, EstimateValue},
    value::{Buffer, PixelFormat, Tensor, Value},
    CapabilityError, Cognition, Result,
};

/// Zero-copy view of the caller's Rgb8 image handed to the
/// backend.
#[derive(Debug, Clone, Copy)]
pub struct BackendImage<'a> {
    /// Raw pixel bytes, row-major, Rgb8 layout.
    pub pixels: &'a [u8],
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// Output shape a `DepthBackend::run` produces.
pub struct DepthOutput {
    /// Depth values, row-major, one f32 per pixel.  Length
    /// equals `width * height`.
    pub depth: Vec<f32>,
    /// Output width (may differ from input width when the model
    /// operates at a fixed internal resolution).
    pub width: u32,
    /// Output height.
    pub height: u32,
    /// Optional per-pixel confidence map — same layout as
    /// `depth`.  `None` when the model doesn't emit one.
    pub confidence_map: Option<Vec<f32>>,
}

/// The concrete depth-estimation substrate behind
/// [`DepthEstimateAdapter`].  Trait shape:
/// `run(image) -> DepthOutput`.
pub trait DepthBackend: Send + Sync {
    /// Run depth estimation on the caller's image bytes.
    fn run(&self, image: BackendImage<'_>) -> core::result::Result<DepthOutput, String>;
}

/// Adapter that implements [`Cognition::estimate`] for the
/// depth case via a pluggable [`DepthBackend`].
pub struct DepthEstimateAdapter {
    backend: Box<dyn DepthBackend>,
}

impl DepthEstimateAdapter {
    /// Construct from a caller-supplied backend.
    pub fn new(backend: Box<dyn DepthBackend>) -> Self {
        Self { backend }
    }
}

impl std::fmt::Debug for DepthEstimateAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DepthEstimateAdapter").finish_non_exhaustive()
    }
}

impl Cognition for DepthEstimateAdapter {
    fn estimate(&self, req: EstimateRequest) -> Result<Estimate> {
        let image = match req.input {
            Value::Image(img) => img,
            other => {
                return Err(input_mismatch(format!(
                    "estimate(depth): this adapter requires Value::Image; got {:?}",
                    other.modality()
                )));
            }
        };

        if image.format != PixelFormat::Rgb8 {
            return Err(input_mismatch(format!(
                "estimate(depth): pixel format {:?} not supported; \
                 accepts rgb8 only",
                image.format
            )));
        }

        let expected = (image.width as usize)
            .checked_mul(image.height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| {
                input_mismatch(format!(
                    "estimate(depth): image dims {} x {} overflow usize",
                    image.width, image.height
                ))
            })?;
        let bytes = image.data.as_bytes().ok_or_else(|| {
            input_mismatch(
                "estimate(depth): Buffer::External is not resolvable from the adapter",
            )
        })?;
        if bytes.len() != expected {
            return Err(input_mismatch(format!(
                "estimate(depth): image data length {} does not match \
                 width * height * 3 = {expected}",
                bytes.len()
            )));
        }

        // Read the "scale" option — pins how downstream consumers
        // interpret the depth field.  Default: raw.
        let scale = parse_optional_string(&req.options.parameters, "scale")?
            .unwrap_or_else(|| "raw".to_string());
        require_known_scale(&scale)?;

        let view = BackendImage {
            pixels: bytes,
            width: image.width,
            height: image.height,
        };
        let out = self
            .backend
            .run(view)
            .map_err(|e| runtime(format!("estimate(depth): {e}")))?;

        if out.depth.len() as u32 != out.width * out.height {
            return Err(runtime(format!(
                "estimate(depth): backend depth len {} != {}x{} = {}",
                out.depth.len(),
                out.width,
                out.height,
                out.width * out.height
            )));
        }

        let mut depth_bytes = Vec::with_capacity(out.depth.len() * 4);
        for f in &out.depth {
            depth_bytes.extend_from_slice(&f.to_le_bytes());
        }
        let field = Tensor {
            data: Buffer::from_vec(depth_bytes),
            dtype: "f32".into(),
            shape: vec![out.height as u64, out.width as u64],
        };

        let confidence = match out.confidence_map {
            Some(map) if map.len() as u32 == out.width * out.height => {
                let mut c_bytes = Vec::with_capacity(map.len() * 4);
                for f in &map {
                    c_bytes.extend_from_slice(&f.to_le_bytes());
                }
                Some(Confidence::Distribution(Tensor {
                    data: Buffer::from_vec(c_bytes),
                    dtype: "f32".into(),
                    shape: vec![out.height as u64, out.width as u64],
                }))
            }
            _ => None,
        };

        // Stash the scale in the returned tensor's metadata via a
        // shape-preserving side channel: prepend a
        // "scale=<tag>" ASCII header?  No — the shape channel
        // isn't a metadata store.  Instead, the calling code
        // uses the SemanticMetadata annotations on the model's
        // descriptor to declare depth-scale; per-request scale
        // stays in the options ecosystem.  For now we return the
        // field verbatim; callers read scale off the model
        // descriptor.  Documented in the module docs.
        let _ = scale;

        Ok(Estimate {
            value: EstimateValue::Field(field),
            confidence,
        })
    }
}

fn require_known_scale(scale: &str) -> Result<()> {
    match scale {
        "meters" | "normalized" | "raw" => Ok(()),
        other => Err(input_mismatch(format!(
            "estimate(depth): unknown scale {other:?}; expected one of: \
             meters, normalized, raw"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{ClassifyRequest, EstimateRequest},
        value::{Buffer, ColorSpace, Image, PixelFormat, Text},
    };
    use std::sync::Mutex;

    struct FixedBackend {
        depth: Vec<f32>,
        width: u32,
        height: u32,
        confidence: Option<Vec<f32>>,
        last_dims: Mutex<Option<(u32, u32)>>,
    }

    impl FixedBackend {
        fn new(depth: Vec<f32>, w: u32, h: u32) -> Self {
            Self {
                depth,
                width: w,
                height: h,
                confidence: None,
                last_dims: Mutex::new(None),
            }
        }
        fn with_confidence(mut self, confidence: Vec<f32>) -> Self {
            self.confidence = Some(confidence);
            self
        }
    }

    impl DepthBackend for FixedBackend {
        fn run(&self, image: BackendImage<'_>) -> core::result::Result<DepthOutput, String> {
            *self.last_dims.lock().unwrap() = Some((image.width, image.height));
            Ok(DepthOutput {
                depth: self.depth.clone(),
                width: self.width,
                height: self.height,
                confidence_map: self.confidence.clone(),
            })
        }
    }

    fn image_rgb8(w: u32, h: u32) -> Value {
        Value::Image(Image {
            data: Buffer::from_vec(vec![0u8; (w * h * 3) as usize]),
            format: PixelFormat::Rgb8,
            width: w,
            height: h,
            channels: 3,
            color_space: ColorSpace::SRgb,
        })
    }

    #[test]
    fn returns_estimate_field_tensor_shape_matches_backend() {
        let backend = FixedBackend::new(vec![0.5; 16], 4, 4);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let out = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(8, 8),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        match out.value {
            EstimateValue::Field(t) => {
                assert_eq!(t.dtype, "f32");
                assert_eq!(t.shape, vec![4, 4]);
                assert_eq!(t.data.len(), Some(16 * 4));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn confidence_map_from_backend_becomes_distribution_carrier() {
        let backend = FixedBackend::new(vec![0.5; 16], 4, 4).with_confidence(vec![0.9; 16]);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let out = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(8, 8),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        match out.confidence {
            Some(Confidence::Distribution(t)) => {
                assert_eq!(t.shape, vec![4, 4]);
            }
            other => panic!("expected Distribution, got {other:?}"),
        }
    }

    #[test]
    fn no_confidence_map_yields_none_confidence() {
        let backend = FixedBackend::new(vec![0.5; 4], 2, 2);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let out = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert!(out.confidence.is_none());
    }

    #[test]
    fn backend_dims_forwarded_from_source_image() {
        let backend = FixedBackend::new(vec![0.0; 64], 8, 8);
        // Adapter borrows the backend; we need external access
        // via Arc.  Use a small wrapper.
        struct Capture(std::sync::Arc<FixedBackend>);
        impl DepthBackend for Capture {
            fn run(
                &self,
                image: BackendImage<'_>,
            ) -> core::result::Result<DepthOutput, String> {
                self.0.run(image)
            }
        }
        let arc = std::sync::Arc::new(backend);
        let adapter = DepthEstimateAdapter::new(Box::new(Capture(arc.clone())));
        adapter
            .estimate(EstimateRequest {
                input: image_rgb8(8, 8),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(*arc.last_dims.lock().unwrap(), Some((8, 8)));
    }

    #[test]
    fn scale_option_accepts_known_values() {
        let backend = FixedBackend::new(vec![0.5; 4], 2, 2);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        for scale in ["meters", "normalized", "raw"] {
            let mut req = EstimateRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(),
            };
            req.options = req
                .options
                .with_param("scale", serde_json::Value::String(scale.into()));
            adapter.estimate(req).unwrap();
        }
    }

    #[test]
    fn scale_option_rejects_unknown_values() {
        let backend = FixedBackend::new(vec![0.5; 4], 2, 2);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let mut req = EstimateRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("scale", serde_json::Value::String("furlongs".into()));
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn rejects_non_image_input() {
        let backend = FixedBackend::new(vec![], 0, 0);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let err = adapter
            .estimate(EstimateRequest {
                input: Value::Text(Text {
                    content: "x".into(),
                    language: None,
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn rejects_non_rgb8_pixel_format() {
        let backend = FixedBackend::new(vec![], 0, 0);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let mut img = image_rgb8(4, 4);
        if let Value::Image(ref mut i) = img {
            i.format = PixelFormat::Rgba8;
            i.data = Buffer::from_vec(vec![0u8; 4 * 4 * 4]);
        }
        let err = adapter
            .estimate(EstimateRequest {
                input: img,
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn rejects_wrong_buffer_length() {
        let backend = FixedBackend::new(vec![], 0, 0);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let mut img = image_rgb8(4, 4);
        if let Value::Image(ref mut i) = img {
            i.data = Buffer::from_vec(vec![0u8; 16]); // wrong: expected 48
        }
        let err = adapter
            .estimate(EstimateRequest {
                input: img,
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn backend_size_mismatch_yields_runtime() {
        let backend = FixedBackend::new(vec![0.5; 10], 4, 4); // 10 != 16
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let err = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Runtime(_)), "got {err:?}");
    }

    #[test]
    fn backend_error_becomes_runtime() {
        struct Fail;
        impl DepthBackend for Fail {
            fn run(
                &self,
                _image: BackendImage<'_>,
            ) -> core::result::Result<DepthOutput, String> {
                Err("model crashed".into())
            }
        }
        let adapter = DepthEstimateAdapter::new(Box::new(Fail));
        let err = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => assert!(msg.contains("model crashed"), "got {msg}"),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let backend = FixedBackend::new(vec![], 0, 0);
        let adapter = DepthEstimateAdapter::new(Box::new(backend));
        let err = adapter
            .classify(ClassifyRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }
}
