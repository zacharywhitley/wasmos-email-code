//! Placeholder implementer of [`Cognition::track`] — a stateless
//! tracker that runs a caller-supplied detect-capable Cognition
//! adapter independently on each frame and returns the detections
//! as tracks.
//!
//! **Retired 2026-09-27** — migrate to `ByteTrackAdapter` from
//! `cognition-capability-adapter-track-bytetrack` (Kalman +
//! Hungarian + two-pass ByteTrack via
//! `cognition-tracking-runtime`) or `Sam2VideoTrackAdapter`
//! from `cognition-capability-adapter-track-sam2-video` (mask-
//! driven).  Both carry `DetectedObject.id` with a stable
//! monotonic identity across frames.
//!
//! # What this is (and isn't)
//!
//! Not a real tracker (ByteTrack / SORT / DeepSORT).  Frames are
//! detected independently; no temporal association, no identity
//! carry, no motion prediction.  A workflow like "detect people
//! in each surveillance frame" fits this shape well; a workflow
//! like "count unique people over a video" needs a stateful
//! tracker.
//!
//! `TrackSession::reset()` is a no-op — there's no state to
//! reset.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]
// See segment-from-detect for the pattern — `#[deprecated]` is
// intended for downstream callers, silenced in-crate.
#![allow(deprecated)]

use cognition_capability_api::{
    cognition::{TrackResult, TrackSession},
    request::{DetectRequest, TrackRequest},
    CapabilityError, Cognition, Result,
};
use std::sync::Arc;

/// Adapter that implements [`Cognition::track`] by producing a
/// stateless per-frame session over a supplied detector.
///
/// **Placeholder — migrate to `ByteTrackAdapter`** (or
/// `Sam2VideoTrackAdapter`) for real temporal association +
/// stable IDs.
#[deprecated(
    since = "0.1.0",
    note = "placeholder; migrate to \
            cognition_capability_adapter_track_bytetrack::ByteTrackAdapter \
            (detect-driven) or \
            cognition_capability_adapter_track_sam2_video::Sam2VideoTrackAdapter \
            (mask-driven)"
)]
pub struct PerFrameTrackAdapter {
    detector: Arc<dyn Cognition + Send + Sync>,
    /// Optional pinned detector model.
    detector_model: Option<String>,
}

impl PerFrameTrackAdapter {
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

impl std::fmt::Debug for PerFrameTrackAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PerFrameTrackAdapter")
            .field("detector_model", &self.detector_model)
            .finish_non_exhaustive()
    }
}

impl Cognition for PerFrameTrackAdapter {
    fn track(&self, model: Option<&str>) -> Result<Box<dyn TrackSession + Send>> {
        // Precedence: caller-supplied model on the track() call
        // overrides the adapter's pinned model.  Both None → no
        // model pin on the underlying detect request.
        let model = model
            .map(|s| s.to_string())
            .or_else(|| self.detector_model.clone());
        Ok(Box::new(PerFrameSession {
            detector: Arc::clone(&self.detector),
            model,
        }))
    }
}

/// The stateless session returned by
/// [`PerFrameTrackAdapter::track`].
struct PerFrameSession {
    detector: Arc<dyn Cognition + Send + Sync>,
    model: Option<String>,
}

impl TrackSession for PerFrameSession {
    fn push(&mut self, req: TrackRequest) -> Result<TrackResult> {
        let detect_req = DetectRequest {
            input: req.frame,
            model: self.model.clone(),
            options: req.options,
        };
        let detection = self.detector.detect(detect_req).map_err(|e| match e {
            CapabilityError::Runtime(msg) => {
                CapabilityError::Runtime(format!("track(per-frame via detect): {msg}"))
            }
            other => other,
        })?;
        Ok(TrackResult {
            tracks: detection.objects,
        })
    }

    fn reset(&mut self) {
        // No state to reset — the whole point of a stateless
        // tracker is that each frame is independent.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{ClassifyRequest, DetectRequest, TrackRequest},
        result::{Box2D, DetectedObject, Detection, Region},
        value::{Buffer, ColorSpace, Image, PixelFormat, Text, Value},
    };
    use std::sync::Mutex;

    struct EchoDetect {
        objects: Vec<DetectedObject>,
        received: Mutex<Vec<DetectRequest>>,
    }

    impl EchoDetect {
        fn new(objects: Vec<DetectedObject>) -> Arc<Self> {
            Arc::new(Self {
                objects,
                received: Mutex::new(Vec::new()),
            })
        }
    }

    impl Cognition for EchoDetect {
        fn detect(&self, req: DetectRequest) -> Result<Detection> {
            self.received.lock().unwrap().push(req);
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
    fn each_push_dispatches_detect_and_returns_tracks() {
        let echo = EchoDetect::new(vec![DetectedObject {
            label: "person".into(),
            score: 0.9,
            region: box2d(0.0, 0.0, 10.0, 10.0),
            id: None,
            is_thing: None,
        }]);
        let adapter = PerFrameTrackAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut session = adapter.track(None).unwrap();
        let r1 = session
            .push(TrackRequest {
                frame: image_rgb8(20, 20),
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(r1.tracks.len(), 1);
        assert_eq!(r1.tracks[0].label, "person");
        // Second push must dispatch another detect.
        let _ = session
            .push(TrackRequest {
                frame: image_rgb8(20, 20),
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(echo.received.lock().unwrap().len(), 2);
    }

    #[test]
    fn track_call_model_overrides_pinned_model() {
        let echo = EchoDetect::new(vec![]);
        let adapter = PerFrameTrackAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>)
            .with_detector_model("pinned-yolo");
        let mut session = adapter.track(Some("caller-yolo")).unwrap();
        session
            .push(TrackRequest {
                frame: image_rgb8(20, 20),
                options: InvocationOptions::default(),
            })
            .unwrap();
        let received = echo.received.lock().unwrap();
        assert_eq!(received[0].model.as_deref(), Some("caller-yolo"));
    }

    #[test]
    fn pinned_model_used_when_track_call_has_none() {
        let echo = EchoDetect::new(vec![]);
        let adapter = PerFrameTrackAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>)
            .with_detector_model("pinned-yolo");
        let mut session = adapter.track(None).unwrap();
        session
            .push(TrackRequest {
                frame: image_rgb8(20, 20),
                options: InvocationOptions::default(),
            })
            .unwrap();
        let received = echo.received.lock().unwrap();
        assert_eq!(received[0].model.as_deref(), Some("pinned-yolo"));
    }

    #[test]
    fn options_pass_through_to_detect() {
        let echo = EchoDetect::new(vec![]);
        let adapter = PerFrameTrackAdapter::new(echo.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut session = adapter.track(None).unwrap();
        let mut req = TrackRequest {
            frame: image_rgb8(20, 20),
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("threshold", serde_json::Value::from(0.4));
        session.push(req).unwrap();
        let received = echo.received.lock().unwrap();
        assert!(received[0]
            .options
            .parameters
            .get("threshold")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.4).abs() < 1e-6)
            .unwrap_or(false));
    }

    #[test]
    fn reset_is_a_noop() {
        // No observable effect — just ensure it doesn't panic.
        let echo = EchoDetect::new(vec![]);
        let adapter = PerFrameTrackAdapter::new(echo);
        let mut session = adapter.track(None).unwrap();
        session.reset();
        session.reset();
    }

    #[test]
    fn detector_error_propagates_with_context() {
        struct Fail;
        impl Cognition for Fail {
            fn detect(&self, _req: DetectRequest) -> Result<Detection> {
                Err(CapabilityError::Runtime("detector down".into()))
            }
        }
        let adapter = PerFrameTrackAdapter::new(Arc::new(Fail));
        let mut session = adapter.track(None).unwrap();
        let err = session
            .push(TrackRequest {
                frame: image_rgb8(20, 20),
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("track(per-frame via detect)"), "got {msg}");
                assert!(msg.contains("detector down"), "got {msg}");
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn empty_detection_yields_empty_tracks() {
        let echo = EchoDetect::new(vec![]);
        let adapter = PerFrameTrackAdapter::new(echo);
        let mut session = adapter.track(None).unwrap();
        let r = session
            .push(TrackRequest {
                frame: image_rgb8(20, 20),
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert!(r.tracks.is_empty());
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let echo = EchoDetect::new(vec![]);
        let adapter = PerFrameTrackAdapter::new(echo);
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
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }

    #[test]
    fn tracks_carry_the_detected_object_shape() {
        let echo = EchoDetect::new(vec![
            DetectedObject {
                label: "cat".into(),
                score: 0.9,
                region: box2d(1.0, 2.0, 3.0, 4.0),
                id: None,
                is_thing: None,
            },
            DetectedObject {
                label: "dog".into(),
                score: 0.7,
                region: box2d(10.0, 20.0, 5.0, 6.0),
                id: None,
                is_thing: None,
            },
        ]);
        let adapter = PerFrameTrackAdapter::new(echo);
        let mut session = adapter.track(None).unwrap();
        let r = session
            .push(TrackRequest {
                frame: image_rgb8(40, 40),
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(r.tracks.len(), 2);
        assert_eq!(r.tracks[0].label, "cat");
        assert_eq!(r.tracks[1].label, "dog");
        match &r.tracks[0].region {
            Region::Box2D(b) => {
                assert_eq!(b.x, 1.0);
                assert_eq!(b.width, 3.0);
            }
            other => panic!("expected Box2D, got {other:?}"),
        }
    }
}
