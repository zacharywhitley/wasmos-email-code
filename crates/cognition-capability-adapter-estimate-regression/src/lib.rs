//! Plan item 3c — generic scalar-regression estimate adapter.
//!
//! Any `Value` passes through to the caller-supplied
//! [`RegressionBackend`]; the returned scalar becomes
//! `EstimateValue::Scalar`.  Backends that emit quantile bounds
//! surface as `Confidence::Interval`.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_core::{parse_optional_f32, runtime};
use cognition_capability_api::{
    request::EstimateRequest,
    result::{Confidence, Estimate, EstimateValue},
    value::Value,
    CapabilityError, Cognition, Result,
};

/// Output shape a `RegressionBackend::run` produces.
pub struct RegressionOutput {
    /// Scalar prediction.
    pub value: f64,
    /// Optional `(low, high)` quantile bounds around the point
    /// estimate — becomes `Confidence::Interval` on the returned
    /// [`Estimate`].
    pub quantiles: Option<(f64, f64)>,
    /// Confidence level for the emitted interval (e.g. 0.90 for
    /// a P10 / P90 quantile pair).  Ignored when `quantiles` is
    /// None.
    pub confidence_level: f32,
}

/// The concrete regression substrate behind
/// [`RegressionEstimateAdapter`].  Every backend takes a
/// caller-supplied `Value` and emits a
/// [`RegressionOutput`] — the adapter stays modality-agnostic.
pub trait RegressionBackend: Send + Sync {
    /// Run the regression head on the caller's input.
    fn run(&self, input: &Value) -> core::result::Result<RegressionOutput, String>;
}

/// Adapter that implements [`Cognition::estimate`] for the
/// scalar-regression case via a pluggable [`RegressionBackend`].
pub struct RegressionEstimateAdapter {
    backend: Box<dyn RegressionBackend>,
}

impl RegressionEstimateAdapter {
    /// Construct from a caller-supplied backend.
    pub fn new(backend: Box<dyn RegressionBackend>) -> Self {
        Self { backend }
    }
}

impl std::fmt::Debug for RegressionEstimateAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegressionEstimateAdapter").finish_non_exhaustive()
    }
}

impl Cognition for RegressionEstimateAdapter {
    fn estimate(&self, req: EstimateRequest) -> Result<Estimate> {
        // Read the "scale" option — passed through for a
        // consuming adapter to enforce range validation.  The
        // adapter doesn't clamp the output; extreme values
        // surface as-is and the caller decides.
        let clamp_min = parse_optional_f32(&req.options.parameters, "clamp-min")?;
        let clamp_max = parse_optional_f32(&req.options.parameters, "clamp-max")?;

        let raw = self
            .backend
            .run(&req.input)
            .map_err(|e| runtime(format!("estimate(regression): {e}")))?;

        let mut value = raw.value;
        if let Some(min) = clamp_min {
            value = value.max(min as f64);
        }
        if let Some(max) = clamp_max {
            value = value.min(max as f64);
        }

        let confidence = raw
            .quantiles
            .map(|(low, high)| Confidence::Interval {
                low: low as f32,
                high: high as f32,
                level: raw.confidence_level,
            });

        Ok(Estimate {
            value: EstimateValue::Scalar(value),
            confidence,
        })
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

    struct FixedRegression {
        value: f64,
        quantiles: Option<(f64, f64)>,
        confidence_level: f32,
    }

    impl FixedRegression {
        fn scalar(v: f64) -> Self {
            Self {
                value: v,
                quantiles: None,
                confidence_level: 0.5,
            }
        }
        fn with_quantiles(v: f64, low: f64, high: f64, level: f32) -> Self {
            Self {
                value: v,
                quantiles: Some((low, high)),
                confidence_level: level,
            }
        }
    }

    impl RegressionBackend for FixedRegression {
        fn run(&self, _input: &Value) -> core::result::Result<RegressionOutput, String> {
            Ok(RegressionOutput {
                value: self.value,
                quantiles: self.quantiles,
                confidence_level: self.confidence_level,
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

    fn text(s: &str) -> Value {
        Value::Text(Text {
            content: s.into(),
            language: None,
        })
    }

    #[test]
    fn returns_scalar_from_backend() {
        let adapter =
            RegressionEstimateAdapter::new(Box::new(FixedRegression::scalar(42.0)));
        let out = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        match out.value {
            EstimateValue::Scalar(n) => assert!((n - 42.0).abs() < 1e-9),
            other => panic!("got {other:?}"),
        }
        assert!(out.confidence.is_none());
    }

    #[test]
    fn quantiles_become_interval_confidence() {
        let adapter = RegressionEstimateAdapter::new(Box::new(
            FixedRegression::with_quantiles(50.0, 45.0, 55.0, 0.9),
        ));
        let out = adapter
            .estimate(EstimateRequest {
                input: text("input"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        match out.confidence {
            Some(Confidence::Interval { low, high, level }) => {
                assert!((low - 45.0).abs() < 1e-4);
                assert!((high - 55.0).abs() < 1e-4);
                assert!((level - 0.9).abs() < 1e-4);
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn adapter_is_modality_agnostic() {
        let adapter =
            RegressionEstimateAdapter::new(Box::new(FixedRegression::scalar(7.5)));
        // Text input.
        let out = adapter
            .estimate(EstimateRequest {
                input: text("something"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert!(matches!(out.value, EstimateValue::Scalar(_)));
        // Image input.
        let out = adapter
            .estimate(EstimateRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert!(matches!(out.value, EstimateValue::Scalar(_)));
    }

    #[test]
    fn clamp_min_clamps_low_values() {
        let adapter =
            RegressionEstimateAdapter::new(Box::new(FixedRegression::scalar(-5.0)));
        let mut req = EstimateRequest {
            input: text("x"),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("clamp-min", serde_json::Value::from(0.0));
        let out = adapter.estimate(req).unwrap();
        match out.value {
            EstimateValue::Scalar(n) => assert!((n - 0.0).abs() < 1e-9),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn clamp_max_clamps_high_values() {
        let adapter =
            RegressionEstimateAdapter::new(Box::new(FixedRegression::scalar(200.0)));
        let mut req = EstimateRequest {
            input: text("x"),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("clamp-max", serde_json::Value::from(100.0));
        let out = adapter.estimate(req).unwrap();
        match out.value {
            EstimateValue::Scalar(n) => assert!((n - 100.0).abs() < 1e-9),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn clamp_range_bounds_both_sides() {
        let adapter =
            RegressionEstimateAdapter::new(Box::new(FixedRegression::scalar(200.0)));
        let mut req = EstimateRequest {
            input: text("x"),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("clamp-min", serde_json::Value::from(0.0))
            .with_param("clamp-max", serde_json::Value::from(100.0));
        let out = adapter.estimate(req).unwrap();
        match out.value {
            EstimateValue::Scalar(n) => assert!((n - 100.0).abs() < 1e-9),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn clamp_option_type_error_bubbles_up() {
        let adapter =
            RegressionEstimateAdapter::new(Box::new(FixedRegression::scalar(50.0)));
        let mut req = EstimateRequest {
            input: text("x"),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("clamp-min", serde_json::Value::String("hi".into()));
        let err = adapter.estimate(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn backend_error_becomes_runtime() {
        struct Fail;
        impl RegressionBackend for Fail {
            fn run(&self, _input: &Value) -> core::result::Result<RegressionOutput, String> {
                Err("model crashed".into())
            }
        }
        let adapter = RegressionEstimateAdapter::new(Box::new(Fail));
        let err = adapter
            .estimate(EstimateRequest {
                input: text("x"),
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
        let adapter =
            RegressionEstimateAdapter::new(Box::new(FixedRegression::scalar(0.0)));
        let err = adapter
            .classify(ClassifyRequest {
                input: text("x"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }
}
