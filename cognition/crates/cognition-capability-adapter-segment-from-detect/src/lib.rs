//! Placeholder implementer of [`Cognition::segment`] — wraps
//! any detect-capable Cognition adapter and turns
//! `Detection.objects[].region: Region::Box2D` into a
//! `Segmentation` where each `Segment.mask` is a rectangular
//! polygon.
//!
//! **Retired 2026-09-27** — migrate to `ComposedSegmentAdapter`
//! from `cognition-capability-adapter-segment-composed`.  This
//! crate stays in-tree as a scaffold + fallback.
//!
//! # What this is (and isn't)
//!
//! Not a real segmenter.  A shipped SAM / U-Net / MaskRCNN
//! runner produces per-pixel masks; this adapter produces the
//! rectangular polygon of the detected box.  Fine as a
//! placeholder shape while callers build against the segment
//! interface — the returned type is still a `Segmentation` with
//! `Segment { label, score, mask: Mask::Polygon(...) }`, so
//! `segment → X` pipelines wire up cleanly and swap in a real
//! segmenter later without downstream changes.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]
// The struct-level `#[deprecated]` (see below) is intended for
// downstream callers; internal uses in impl blocks + tests would
// otherwise warn.  Silence them at the crate root.
#![allow(deprecated)]

use cognition_capability_adapter_core::{input_mismatch, runtime};
use cognition_capability_api::{
    request::{DetectRequest, SegmentRequest},
    result::{Mask, Region, Segment, Segmentation},
    value::Value,
    CapabilityError, Cognition, Result,
};
use std::sync::Arc;

/// Adapter that implements [`Cognition::segment`] by wrapping a
/// detect-capable Cognition adapter.
///
/// **Placeholder — migrate to `ComposedSegmentAdapter`** from
/// `cognition-capability-adapter-segment-composed` when a real
/// segmentation runner is available.  This crate stays in-tree
/// as a scaffold + fallback for rectangular-polygon-per-detect
/// pipelines.
#[deprecated(
    since = "0.1.0",
    note = "placeholder; migrate to \
            cognition_capability_adapter_segment_composed::ComposedSegmentAdapter \
            when a real segmentation runner is available"
)]
pub struct SegmentFromDetectAdapter {
    detector: Arc<dyn Cognition + Send + Sync>,
    /// Optional pinned detector model.
    detector_model: Option<String>,
}

#[allow(deprecated)]
impl SegmentFromDetectAdapter {
    /// Construct from a detect Cognition adapter.
    pub fn new(detector: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self {
            detector,
            detector_model: None,
        }
    }

    /// Pin the detector-side model identifier.
    #[must_use]
    pub fn with_detector_model(mut self, model: impl Into<String>) -> Self {
        self.detector_model = Some(model.into());
        self
    }
}

impl std::fmt::Debug for SegmentFromDetectAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SegmentFromDetectAdapter")
            .field("detector_model", &self.detector_model)
            .finish_non_exhaustive()
    }
}

impl Cognition for SegmentFromDetectAdapter {
    fn segment(&self, req: SegmentRequest) -> Result<Segmentation> {
        // Segmentation only makes sense over Value::Image today.
        match &req.input {
            Value::Image(_) => {}
            other => {
                return Err(input_mismatch(format!(
                    "segment: this adapter requires Value::Image; got {:?}",
                    other.modality()
                )));
            }
        }

        // Route the same options through to detect; the caller
        // can pass "threshold" / "max-detections" the way they
        // would for detect.
        let detect_req = DetectRequest {
            input: req.input.clone(),
            model: self.detector_model.clone().or(req.model),
            options: req.options,
        };
        let detection = self.detector.detect(detect_req).map_err(|e| match e {
            // Adapter's detect errors bubble up as-is; wrap
            // Runtime with an explanatory prefix so the caller
            // knows the failure came from the segment→detect
            // routing.
            CapabilityError::Runtime(msg) => runtime(format!("segment(via detect): {msg}")),
            other => other,
        })?;

        let segments = detection
            .objects
            .into_iter()
            .filter_map(|obj| match obj.region {
                Region::Box2D(b) => Some(Segment {
                    label: Some(obj.label),
                    score: Some(obj.score),
                    is_thing: None,
                    mask: Mask::Polygon(vec![vec![
                        (b.x, b.y),
                        (b.x + b.width, b.y),
                        (b.x + b.width, b.y + b.height),
                        (b.x, b.y + b.height),
                    ]]),
                }),
                _ => None, // Non-Box2D detections have no natural rectangular mask.
            })
            .collect();

        Ok(Segmentation { segments })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{ClassifyRequest, DetectRequest},
        result::{Box2D, DetectedObject, Detection, Region, TextSpan},
        value::{Buffer, ColorSpace, Image, PixelFormat, Text},
    };
    use std::sync::Mutex;

    struct EchoDetect {
        objects: Vec<DetectedObject>,
        last_request: Mutex<Option<DetectRequest>>,
    }

    impl EchoDetect {
        fn new(objects: Vec<DetectedObject>) -> Arc<Self> {
            Arc::new(Self {
                objects,
                last_request: Mutex::new(None),
            })
        }
    }

    impl Cognition for EchoDetect {
        fn detect(&self, req: DetectRequest) -> Result<Detection> {
            *self.last_request.lock().unwrap() = Some(req);
            Ok(Detection {
                objects: self.objects.clone(),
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

    fn box2d(x: f32, y: f32, w: f32, h: f32) -> Region {
        Region::Box2D(Box2D {
            x,
            y,
            width: w,
            height: h,
        })
    }

    #[test]
    fn returns_one_polygon_segment_per_box_detection() {
        let echo = EchoDetect::new(vec![
            DetectedObject {
                label: "cat".into(),
                score: 0.9,
                region: box2d(10.0, 20.0, 30.0, 40.0),
                id: None,
                is_thing: None,
            },
            DetectedObject {
                label: "dog".into(),
                score: 0.8,
                region: box2d(100.0, 100.0, 20.0, 20.0),
                id: None,
                is_thing: None,
            },
        ]);
        let adapter = SegmentFromDetectAdapter::new(echo);
        let out = adapter
            .segment(SegmentRequest {
                input: image_rgb8(200, 200),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.segments.len(), 2);
        assert_eq!(out.segments[0].label.as_deref(), Some("cat"));
        assert_eq!(out.segments[0].score, Some(0.9));
        match &out.segments[0].mask {
            Mask::Polygon(rings) => {
                assert_eq!(rings.len(), 1);
                let outer = &rings[0];
                assert_eq!(outer.len(), 4);
                assert_eq!(outer[0], (10.0, 20.0));
                assert_eq!(outer[1], (40.0, 20.0));
                assert_eq!(outer[2], (40.0, 60.0));
                assert_eq!(outer[3], (10.0, 60.0));
            }
            other => panic!("expected Polygon, got {other:?}"),
        }
    }

    #[test]
    fn skips_non_box2d_regions() {
        let echo = EchoDetect::new(vec![
            DetectedObject {
                label: "ok".into(),
                score: 0.9,
                region: box2d(0.0, 0.0, 10.0, 10.0),
                id: None,
                is_thing: None,
            },
            DetectedObject {
                label: "skip".into(),
                score: 0.9,
                region: Region::Span(TextSpan { start: 0, end: 5 }),
                id: None,
                is_thing: None,
            },
        ]);
        let adapter = SegmentFromDetectAdapter::new(echo);
        let out = adapter
            .segment(SegmentRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.segments.len(), 1);
        assert_eq!(out.segments[0].label.as_deref(), Some("ok"));
    }

    #[test]
    fn empty_detection_yields_empty_segmentation() {
        let echo = EchoDetect::new(vec![]);
        let adapter = SegmentFromDetectAdapter::new(echo);
        let out = adapter
            .segment(SegmentRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert!(out.segments.is_empty());
    }

    #[test]
    fn rejects_non_image_input() {
        let echo = EchoDetect::new(vec![]);
        let adapter = SegmentFromDetectAdapter::new(echo);
        let err = adapter
            .segment(SegmentRequest {
                input: Value::Text(Text {
                    content: "not an image".into(),
                    language: None,
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn forwards_detector_model_pin() {
        let echo = EchoDetect::new(vec![]);
        let adapter = SegmentFromDetectAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>)
            .with_detector_model("yolov8n");
        adapter
            .segment(SegmentRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        assert_eq!(req.model.as_deref(), Some("yolov8n"));
    }

    #[test]
    fn segment_request_model_used_when_no_pin() {
        let echo = EchoDetect::new(vec![]);
        let adapter =
            SegmentFromDetectAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        adapter
            .segment(SegmentRequest {
                input: image_rgb8(20, 20),
                model: Some("via-request".into()),
                options: InvocationOptions::default(),
            })
            .unwrap();
        let req = echo.last_request.lock().unwrap().clone().unwrap();
        assert_eq!(req.model.as_deref(), Some("via-request"));
    }

    #[test]
    fn options_pass_through_to_detect() {
        let echo = EchoDetect::new(vec![]);
        let adapter =
            SegmentFromDetectAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut req = SegmentRequest {
            input: image_rgb8(20, 20),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("threshold", serde_json::Value::from(0.5));
        adapter.segment(req).unwrap();
        let inner = echo.last_request.lock().unwrap().clone().unwrap();
        assert!(inner
            .options
            .parameters
            .get("threshold")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.5).abs() < 1e-6)
            .unwrap_or(false));
    }

    #[test]
    fn detector_error_propagates_with_context() {
        struct Fail;
        impl Cognition for Fail {
            fn detect(&self, _req: DetectRequest) -> Result<Detection> {
                Err(CapabilityError::Runtime("detector down".into()))
            }
        }
        let adapter = SegmentFromDetectAdapter::new(Arc::new(Fail));
        let err = adapter
            .segment(SegmentRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("segment(via detect)"), "got {msg}");
                assert!(msg.contains("detector down"), "got {msg}");
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let echo = EchoDetect::new(vec![]);
        let adapter = SegmentFromDetectAdapter::new(echo);
        let err = adapter
            .classify(ClassifyRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }
}
