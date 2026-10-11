//! Placeholder implementer of [`Cognition::estimate`] for the
//! "count-of-detected-objects" case via a caller-supplied
//! detect-capable Cognition adapter.
//!
//! **Retired 2026-09-27** — general estimate substrates now
//! live in `cognition-capability-adapter-estimate-depth` (Depth-
//! Anything / DPT / MiDaS), `-estimate-flow` (RAFT / GMFlow /
//! PWC-Net), and `-estimate-regression` (scalar heads).  This
//! crate stays for the specific "how many X" case, which is a
//! genuinely common estimate shape that doesn't need a
//! regression head.
//!
//! # Scope
//!
//! Not a general regression estimator.  Depth / flow / risk /
//! pose estimators each need dedicated runners.  This adapter
//! narrowly covers "how many X are in the input", which is a
//! common ask (crowd counting, part counting, inventory
//! auditing) and doesn't need a regression head.
//!
//! # Options
//!
//! * `"label-filter"` — string; count only detections whose
//!   label case-insensitively equals this value.  Unset counts
//!   every detected object.
//! * `"threshold"` / `"iou-threshold"` / `"max-detections"` —
//!   passed through to the underlying detector.
//!
//! # Confidence
//!
//! The returned `Estimate.confidence` carries an
//! `Interval { low, high, level }` where `low`/`high` are the
//! min/max detection scores of the counted objects, and `level`
//! is 0.5 (a "these are the raw min/max, not a statistical CI"
//! marker).  Empty count → no confidence carrier.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]
// The struct-level `#[deprecated]` below is intended for
// downstream callers; internal uses in impl blocks + tests
// silenced here.
#![allow(deprecated)]

use cognition_capability_adapter_core::{input_mismatch, parse_optional_string, runtime};
use cognition_capability_api::{
    request::{DetectRequest, EstimateRequest},
    result::{Confidence, Estimate, EstimateValue},
    value::Value,
    CapabilityError, Cognition, Result,
};
use std::sync::Arc;

/// Adapter that implements [`Cognition::estimate`] as a count
/// over a wrapped detector.
///
/// **Placeholder for the general estimate case — migrate to
/// `DepthEstimateAdapter` / `FlowEstimateAdapter` /
/// `RegressionEstimateAdapter`** in the sibling crates for real
/// depth / flow / regression heads.  Kept in-tree for the
/// specific "how many X" case, which is a legitimate use.
#[deprecated(
    since = "0.1.0",
    note = "placeholder for the general estimate case; migrate to \
            cognition_capability_adapter_estimate_depth::DepthEstimateAdapter, \
            cognition_capability_adapter_estimate_flow::FlowEstimateAdapter, \
            or cognition_capability_adapter_estimate_regression::RegressionEstimateAdapter"
)]
pub struct EstimateCountAdapter {
    detector: Arc<dyn Cognition + Send + Sync>,
    /// Optional pinned detector model.
    detector_model: Option<String>,
}

impl EstimateCountAdapter {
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

impl std::fmt::Debug for EstimateCountAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EstimateCountAdapter")
            .field("detector_model", &self.detector_model)
            .finish_non_exhaustive()
    }
}

impl Cognition for EstimateCountAdapter {
    fn estimate(&self, req: EstimateRequest) -> Result<Estimate> {
        match &req.input {
            Value::Image(_) => {}
            other => {
                return Err(input_mismatch(format!(
                    "estimate(count): this adapter requires Value::Image; got {:?}",
                    other.modality()
                )));
            }
        }

        let label_filter = parse_optional_string(&req.options.parameters, "label-filter")?;

        // Route detect with the same options.  The
        // "label-filter" parameter is a count-side concern; the
        // detector doesn't consume it (extra unknown params
        // are ignored by convention).
        let detect_req = DetectRequest {
            input: req.input.clone(),
            model: self.detector_model.clone().or(req.model),
            options: req.options,
        };
        let detection = self.detector.detect(detect_req).map_err(|e| match e {
            CapabilityError::Runtime(msg) => runtime(format!("estimate(count via detect): {msg}")),
            other => other,
        })?;

        let filtered: Vec<_> = match &label_filter {
            Some(lbl) => {
                let lower = lbl.to_ascii_lowercase();
                detection
                    .objects
                    .iter()
                    .filter(|o| o.label.eq_ignore_ascii_case(&lower))
                    .collect()
            }
            None => detection.objects.iter().collect(),
        };
        let count = filtered.len();

        let confidence = if filtered.is_empty() {
            None
        } else {
            let mut lo = f32::INFINITY;
            let mut hi = f32::NEG_INFINITY;
            for obj in &filtered {
                if obj.score < lo {
                    lo = obj.score;
                }
                if obj.score > hi {
                    hi = obj.score;
                }
            }
            Some(Confidence::Interval {
                low: lo,
                high: hi,
                level: 0.5,
            })
        };

        Ok(Estimate {
            value: EstimateValue::Scalar(count as f64),
            confidence,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{ClassifyRequest, DetectRequest, EstimateRequest},
        result::{Box2D, DetectedObject, Detection, Region},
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

    fn obj(label: &str, score: f32) -> DetectedObject {
        DetectedObject {
            label: label.into(),
            score,
            region: Region::Box2D(Box2D {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            }),
            id: None,
            is_thing: None,
        }
    }

    #[test]
    fn counts_all_detected_objects_when_no_filter() {
        let echo = EchoDetect::new(vec![
            obj("person", 0.9),
            obj("dog", 0.8),
            obj("cat", 0.6),
        ]);
        let adapter = EstimateCountAdapter::new(echo);
        let out = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        match out.value {
            EstimateValue::Scalar(n) => assert!((n - 3.0).abs() < 1e-6),
            other => panic!("expected Scalar, got {other:?}"),
        }
        // Confidence Interval: low=0.6, high=0.9.
        match out.confidence {
            Some(Confidence::Interval { low, high, level }) => {
                assert!((low - 0.6).abs() < 1e-4);
                assert!((high - 0.9).abs() < 1e-4);
                assert!((level - 0.5).abs() < 1e-4);
            }
            other => panic!("expected Interval confidence, got {other:?}"),
        }
    }

    #[test]
    fn label_filter_counts_matching_objects_only() {
        let echo = EchoDetect::new(vec![
            obj("person", 0.9),
            obj("person", 0.8),
            obj("dog", 0.7),
        ]);
        let adapter = EstimateCountAdapter::new(echo);
        let mut req = EstimateRequest {
            input: image_rgb8(20, 20),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("label-filter", serde_json::Value::String("person".into()));
        let out = adapter.estimate(req).unwrap();
        match out.value {
            EstimateValue::Scalar(n) => assert!((n - 2.0).abs() < 1e-6),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn label_filter_is_case_insensitive() {
        let echo = EchoDetect::new(vec![
            obj("Person", 0.9),
            obj("PERSON", 0.8),
            obj("Dog", 0.7),
        ]);
        let adapter = EstimateCountAdapter::new(echo);
        let mut req = EstimateRequest {
            input: image_rgb8(20, 20),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("label-filter", serde_json::Value::String("person".into()));
        let out = adapter.estimate(req).unwrap();
        match out.value {
            EstimateValue::Scalar(n) => assert!((n - 2.0).abs() < 1e-6),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn empty_detection_yields_zero_and_no_confidence() {
        let echo = EchoDetect::new(vec![]);
        let adapter = EstimateCountAdapter::new(echo);
        let out = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        match out.value {
            EstimateValue::Scalar(n) => assert_eq!(n, 0.0),
            other => panic!("got {other:?}"),
        }
        assert!(out.confidence.is_none());
    }

    #[test]
    fn confidence_reflects_filtered_scores_not_all_scores() {
        // Filter picks 0.9 + 0.7 (person); the dog at 0.4
        // should NOT drag the interval down.
        let echo = EchoDetect::new(vec![
            obj("person", 0.9),
            obj("person", 0.7),
            obj("dog", 0.4),
        ]);
        let adapter = EstimateCountAdapter::new(echo);
        let mut req = EstimateRequest {
            input: image_rgb8(20, 20),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("label-filter", serde_json::Value::String("person".into()));
        let out = adapter.estimate(req).unwrap();
        match out.confidence {
            Some(Confidence::Interval { low, high, .. }) => {
                assert!((low - 0.7).abs() < 1e-4, "low = {low}");
                assert!((high - 0.9).abs() < 1e-4, "high = {high}");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn rejects_non_image_input() {
        let echo = EchoDetect::new(vec![]);
        let adapter = EstimateCountAdapter::new(echo);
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
    fn label_filter_wrong_type_yields_input_mismatch() {
        let echo = EchoDetect::new(vec![obj("person", 0.9)]);
        let adapter = EstimateCountAdapter::new(echo);
        let mut req = EstimateRequest {
            input: image_rgb8(20, 20),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("label-filter", serde_json::Value::from(42));
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn forwards_detector_model_pin() {
        let echo = EchoDetect::new(vec![]);
        let adapter = EstimateCountAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>)
            .with_detector_model("pinned");
        adapter
            .estimate(EstimateRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        let inner = echo.last_request.lock().unwrap().clone().unwrap();
        assert_eq!(inner.model.as_deref(), Some("pinned"));
    }

    #[test]
    fn request_model_used_when_no_pin() {
        let echo = EchoDetect::new(vec![]);
        let adapter =
            EstimateCountAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        adapter
            .estimate(EstimateRequest {
                input: image_rgb8(20, 20),
                model: Some("via-request".into()),
                options: InvocationOptions::default(),
            })
            .unwrap();
        let inner = echo.last_request.lock().unwrap().clone().unwrap();
        assert_eq!(inner.model.as_deref(), Some("via-request"));
    }

    #[test]
    fn detector_options_pass_through() {
        let echo = EchoDetect::new(vec![]);
        let adapter =
            EstimateCountAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut req = EstimateRequest {
            input: image_rgb8(20, 20),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("threshold", serde_json::Value::from(0.3))
            .with_param("max-detections", serde_json::Value::from(100));
        adapter.estimate(req).unwrap();
        let inner = echo.last_request.lock().unwrap().clone().unwrap();
        assert!(inner
            .options
            .parameters
            .get("threshold")
            .and_then(|v| v.as_f64())
            .is_some());
        assert!(inner.options.parameters.get("max-detections").is_some());
    }

    #[test]
    fn detector_error_propagates_with_context() {
        struct Fail;
        impl Cognition for Fail {
            fn detect(&self, _req: DetectRequest) -> Result<Detection> {
                Err(CapabilityError::Runtime("detector down".into()))
            }
        }
        let adapter = EstimateCountAdapter::new(Arc::new(Fail));
        let err = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(20, 20),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("estimate(count via detect)"), "got {msg}");
                assert!(msg.contains("detector down"), "got {msg}");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let echo = EchoDetect::new(vec![]);
        let adapter = EstimateCountAdapter::new(echo);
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
