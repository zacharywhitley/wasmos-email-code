//! Plan item 3b — optical-flow estimation adapter.
//!
//! `EstimateRequest.input: Value::Image` supplies frame A;
//! `options.parameters["reference-frame"]` supplies frame B as
//! a JSON object:
//!
//! ```json
//! {
//!   "width": 640,
//!   "height": 480,
//!   "rgb8_base64": "<base64 of width*height*3 raw pixel bytes>"
//! }
//! ```
//!
//! Two-frame decision matches the plan's argument for avoiding
//! a new Value variant.  Returns `EstimateValue::Field(Tensor)`
//! with shape `[height, width, 2]` — per-pixel `(dx, dy)` flow
//! vectors in source-pixel coordinates.
//!
//! Substrate is pluggable via [`FlowBackend`] — a RAFT-small
//! ONNX runner is the natural default; test-only fakes wire in
//! the same trait.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use base64::Engine as _;
use cognition_capability_adapter_core::{input_mismatch, runtime};
use cognition_capability_api::{
    request::EstimateRequest,
    result::{Estimate, EstimateValue},
    value::{Buffer, PixelFormat, Tensor, Value},
    CapabilityError, Cognition, Result,
};

/// Zero-copy view of a caller-supplied frame handed to the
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

/// Output shape a `FlowBackend::run` produces.
pub struct FlowOutput {
    /// Flow field, row-major, `width * height * 2` f32s
    /// interleaved as `(dx, dy)` per pixel.
    pub flow: Vec<f32>,
    /// Output width.  Must match the source frames' width.
    pub width: u32,
    /// Output height.  Must match the source frames' height.
    pub height: u32,
}

/// The concrete flow-estimation substrate behind
/// [`FlowEstimateAdapter`].
pub trait FlowBackend: Send + Sync {
    /// Run optical flow on frame A → frame B (frame A is the
    /// caller's input, frame B is the reference frame).
    fn run(
        &self,
        frame_a: BackendImage<'_>,
        frame_b: BackendImage<'_>,
    ) -> core::result::Result<FlowOutput, String>;
}

/// Adapter that implements [`Cognition::estimate`] for the
/// optical-flow case via a pluggable [`FlowBackend`].
pub struct FlowEstimateAdapter {
    backend: Box<dyn FlowBackend>,
}

impl FlowEstimateAdapter {
    /// Construct from a caller-supplied backend.
    pub fn new(backend: Box<dyn FlowBackend>) -> Self {
        Self { backend }
    }
}

impl std::fmt::Debug for FlowEstimateAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlowEstimateAdapter").finish_non_exhaustive()
    }
}

impl Cognition for FlowEstimateAdapter {
    fn estimate(&self, req: EstimateRequest) -> Result<Estimate> {
        let image = match req.input {
            Value::Image(img) => img,
            other => {
                return Err(input_mismatch(format!(
                    "estimate(flow): input must be Value::Image (frame A); got {:?}",
                    other.modality()
                )));
            }
        };
        if image.format != PixelFormat::Rgb8 {
            return Err(input_mismatch(format!(
                "estimate(flow): frame A pixel format {:?} not supported; \
                 accepts rgb8 only",
                image.format
            )));
        }
        let expected = (image.width as usize)
            .checked_mul(image.height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| {
                input_mismatch("estimate(flow): frame A dims overflow usize")
            })?;
        let frame_a_bytes = image.data.as_bytes().ok_or_else(|| {
            input_mismatch(
                "estimate(flow): frame A Buffer::External not resolvable from the adapter",
            )
        })?;
        if frame_a_bytes.len() != expected {
            return Err(input_mismatch(format!(
                "estimate(flow): frame A data length {} != width * height * 3 = {expected}",
                frame_a_bytes.len()
            )));
        }

        let ref_frame = parse_reference_frame(&req.options.parameters, image.width, image.height)?;
        // `ref_frame` owns its bytes; borrow into a
        // BackendImage.
        let frame_b_view = BackendImage {
            pixels: &ref_frame.rgb8,
            width: ref_frame.width,
            height: ref_frame.height,
        };
        let frame_a_view = BackendImage {
            pixels: frame_a_bytes,
            width: image.width,
            height: image.height,
        };

        let out = self
            .backend
            .run(frame_a_view, frame_b_view)
            .map_err(|e| runtime(format!("estimate(flow): {e}")))?;

        let expected_flow_len = (out.width as usize) * (out.height as usize) * 2;
        if out.flow.len() != expected_flow_len {
            return Err(runtime(format!(
                "estimate(flow): backend flow len {} != {}x{}x2 = {expected_flow_len}",
                out.flow.len(),
                out.width,
                out.height
            )));
        }

        let mut bytes = Vec::with_capacity(out.flow.len() * 4);
        for f in &out.flow {
            bytes.extend_from_slice(&f.to_le_bytes());
        }
        let field = Tensor {
            data: Buffer::from_vec(bytes),
            dtype: "f32".into(),
            shape: vec![out.height as u64, out.width as u64, 2],
        };
        Ok(Estimate {
            value: EstimateValue::Field(field),
            confidence: None,
        })
    }
}

/// Reference-frame payload parsed out of
/// `options.parameters["reference-frame"]`.
struct RefFrame {
    width: u32,
    height: u32,
    rgb8: Vec<u8>,
}

fn parse_reference_frame(
    params: &serde_json::Map<String, serde_json::Value>,
    expected_width: u32,
    expected_height: u32,
) -> Result<RefFrame> {
    let raw = params.get("reference-frame").ok_or_else(|| {
        input_mismatch(
            "estimate(flow): options.parameters[\"reference-frame\"] is required — \
             it carries frame B for two-frame flow estimation",
        )
    })?;
    let obj = raw.as_object().ok_or_else(|| {
        input_mismatch(format!(
            "estimate(flow): options.parameters[\"reference-frame\"] must be an object, got {raw:?}"
        ))
    })?;
    let width = obj
        .get("width")
        .and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| {
            input_mismatch(
                "estimate(flow): reference-frame.width must be a u32 non-negative integer",
            )
        })?;
    let height = obj
        .get("height")
        .and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| {
            input_mismatch(
                "estimate(flow): reference-frame.height must be a u32 non-negative integer",
            )
        })?;
    if width != expected_width || height != expected_height {
        return Err(input_mismatch(format!(
            "estimate(flow): frame A is {expected_width}x{expected_height} \
             but reference-frame is {width}x{height}; flow needs matching dims"
        )));
    }
    let b64 = obj
        .get("rgb8_base64")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            input_mismatch(
                "estimate(flow): reference-frame.rgb8_base64 must be a base64-encoded string \
                 of width*height*3 raw pixel bytes",
            )
        })?;
    let rgb8 = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| input_mismatch(format!("estimate(flow): reference-frame.rgb8_base64: {e}")))?;
    let expected = (width as usize) * (height as usize) * 3;
    if rgb8.len() != expected {
        return Err(input_mismatch(format!(
            "estimate(flow): reference-frame decoded byte length {} != {}x{}x3 = {expected}",
            rgb8.len(),
            width,
            height,
        )));
    }
    Ok(RefFrame {
        width,
        height,
        rgb8,
    })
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

    struct FixedFlowBackend {
        flow: Vec<f32>,
        width: u32,
        height: u32,
        last_dims: Mutex<Option<((u32, u32), (u32, u32))>>,
    }

    impl FixedFlowBackend {
        fn new(flow: Vec<f32>, w: u32, h: u32) -> Self {
            Self {
                flow,
                width: w,
                height: h,
                last_dims: Mutex::new(None),
            }
        }
    }

    impl FlowBackend for FixedFlowBackend {
        fn run(
            &self,
            frame_a: BackendImage<'_>,
            frame_b: BackendImage<'_>,
        ) -> core::result::Result<FlowOutput, String> {
            *self.last_dims.lock().unwrap() =
                Some(((frame_a.width, frame_a.height), (frame_b.width, frame_b.height)));
            Ok(FlowOutput {
                flow: self.flow.clone(),
                width: self.width,
                height: self.height,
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

    fn ref_frame_param(w: u32, h: u32) -> serde_json::Value {
        let pixels = vec![0u8; (w * h * 3) as usize];
        let b64 = base64::engine::general_purpose::STANDARD.encode(&pixels);
        serde_json::json!({
            "width": w,
            "height": h,
            "rgb8_base64": b64,
        })
    }

    #[test]
    fn returns_flow_field_tensor_shape_matches_backend() {
        let backend = FixedFlowBackend::new(vec![0.5; 4 * 4 * 2], 4, 4);
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
        let mut req = EstimateRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("reference-frame", ref_frame_param(4, 4));
        let out = adapter.estimate(req).unwrap();
        match out.value {
            EstimateValue::Field(t) => {
                assert_eq!(t.dtype, "f32");
                assert_eq!(t.shape, vec![4, 4, 2]);
                assert_eq!(t.data.len(), Some(4 * 4 * 2 * 4));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn missing_reference_frame_yields_input_mismatch() {
        let backend = FixedFlowBackend::new(vec![0.0; 4 * 4 * 2], 4, 4);
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
        let err = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(), // no ref frame
            })
            .unwrap_err();
        match err {
            CapabilityError::InputMismatch(msg) => {
                assert!(msg.contains("reference-frame"), "got {msg}")
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn reference_frame_dim_mismatch_rejected() {
        let backend = FixedFlowBackend::new(vec![0.0; 4 * 4 * 2], 4, 4);
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
        let mut req = EstimateRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("reference-frame", ref_frame_param(8, 8)); // wrong size
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn reference_frame_bad_base64_rejected() {
        let backend = FixedFlowBackend::new(vec![0.0; 4 * 4 * 2], 4, 4);
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
        let mut req = EstimateRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param(
            "reference-frame",
            serde_json::json!({
                "width": 4,
                "height": 4,
                "rgb8_base64": "not-valid-base64!!!"
            }),
        );
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn reference_frame_wrong_byte_count_rejected() {
        let backend = FixedFlowBackend::new(vec![0.0; 4 * 4 * 2], 4, 4);
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
        let mut req = EstimateRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        // Only 12 bytes of data but claims 4x4 (needs 48).
        let short_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 12]);
        req.options = req.options.with_param(
            "reference-frame",
            serde_json::json!({
                "width": 4,
                "height": 4,
                "rgb8_base64": short_b64,
            }),
        );
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn both_frames_reach_backend_with_matching_dims() {
        use std::sync::Arc;
        struct Capture(Arc<FixedFlowBackend>);
        impl FlowBackend for Capture {
            fn run(
                &self,
                a: BackendImage<'_>,
                b: BackendImage<'_>,
            ) -> core::result::Result<FlowOutput, String> {
                self.0.run(a, b)
            }
        }
        let backend = Arc::new(FixedFlowBackend::new(vec![0.0; 8 * 8 * 2], 8, 8));
        let adapter = FlowEstimateAdapter::new(Box::new(Capture(backend.clone())));
        let mut req = EstimateRequest {
            input: image_rgb8(8, 8),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("reference-frame", ref_frame_param(8, 8));
        adapter.estimate(req).unwrap();
        let ((aw, ah), (bw, bh)) = backend.last_dims.lock().unwrap().unwrap();
        assert_eq!((aw, ah), (8, 8));
        assert_eq!((bw, bh), (8, 8));
    }

    #[test]
    fn non_image_input_rejected() {
        let backend = FixedFlowBackend::new(vec![], 0, 0);
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
        let mut req = EstimateRequest {
            input: Value::Text(Text {
                content: "x".into(),
                language: None,
            }),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("reference-frame", ref_frame_param(4, 4));
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn non_rgb8_frame_a_rejected() {
        let backend = FixedFlowBackend::new(vec![], 0, 0);
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
        let mut img = image_rgb8(4, 4);
        if let Value::Image(ref mut i) = img {
            i.format = PixelFormat::Rgba8;
            i.data = Buffer::from_vec(vec![0u8; 4 * 4 * 4]);
        }
        let mut req = EstimateRequest {
            input: img,
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("reference-frame", ref_frame_param(4, 4));
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn backend_flow_length_mismatch_yields_runtime() {
        let backend = FixedFlowBackend::new(vec![0.0; 10], 4, 4); // 10 != 4*4*2
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
        let mut req = EstimateRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("reference-frame", ref_frame_param(4, 4));
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::Runtime(_)));
    }

    #[test]
    fn backend_error_becomes_runtime() {
        struct Fail;
        impl FlowBackend for Fail {
            fn run(
                &self,
                _a: BackendImage<'_>,
                _b: BackendImage<'_>,
            ) -> core::result::Result<FlowOutput, String> {
                Err("model crashed".into())
            }
        }
        let adapter = FlowEstimateAdapter::new(Box::new(Fail));
        let mut req = EstimateRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("reference-frame", ref_frame_param(4, 4));
        let err = adapter.estimate(req).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => assert!(msg.contains("model crashed"), "got {msg}"),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let backend = FixedFlowBackend::new(vec![], 0, 0);
        let adapter = FlowEstimateAdapter::new(Box::new(backend));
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
