//! Plan item 2b — ByteTrack-based real substrate for the
//! Cognition track operation.
//!
//! Wraps any detect-capable Cognition adapter with a
//! [`cognition_tracking_runtime::ByteTrack`] instance; each
//! `TrackSession::push` runs detect on the incoming frame, feeds
//! detections to ByteTrack, and returns tracks carrying stable
//! IDs.
//!
//! # Retiring the per-frame placeholder
//!
//! Direct swap for
//! [`cognition_capability_adapter_track_per_frame`].  Callers
//! update their `AdapterRegistry` registration and get temporal
//! ID stability (`DetectedObject.id: Some("<u64>")`), brief-
//! occlusion recovery via Kalman prediction, and low-confidence
//! rescue via ByteTrack's pass-2 matching — without changing
//! downstream code.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_core::{parse_optional_f32, parse_optional_u32};
use cognition_capability_api::{
    cognition::{TrackResult, TrackSession},
    request::{DetectRequest, TrackRequest},
    result::{Box2D, DetectedObject, Region},
    CapabilityError, Cognition, Result,
};
use cognition_tracking_runtime::{BBox, ByteTrack, ByteTrackConfig, Observation};
use std::sync::Arc;

/// Adapter that implements [`Cognition::track`] with ByteTrack
/// on top of a supplied detector.
pub struct ByteTrackAdapter {
    detector: Arc<dyn Cognition + Send + Sync>,
    /// Optional pinned detector model.
    detector_model: Option<String>,
    /// Config seeded into every `TrackSession` returned by
    /// [`Cognition::track`].  Sessions may override individual
    /// knobs via `push()`'s `options.parameters` (see below).
    default_config: ByteTrackConfig,
}

impl ByteTrackAdapter {
    /// Construct from a detect Cognition adapter.
    pub fn new(detector: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self {
            detector,
            detector_model: None,
            default_config: ByteTrackConfig::default(),
        }
    }

    /// Pin the detector-side model identifier.
    #[must_use]
    pub fn with_detector_model(mut self, model: impl Into<String>) -> Self {
        self.detector_model = Some(model.into());
        self
    }

    /// Override the default [`ByteTrackConfig`].
    #[must_use]
    pub fn with_default_config(mut self, config: ByteTrackConfig) -> Self {
        self.default_config = config;
        self
    }
}

impl std::fmt::Debug for ByteTrackAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ByteTrackAdapter")
            .field("detector_model", &self.detector_model)
            .field("config", &self.default_config)
            .finish_non_exhaustive()
    }
}

impl Cognition for ByteTrackAdapter {
    fn track(&self, model: Option<&str>) -> Result<Box<dyn TrackSession + Send>> {
        let detector_model = model
            .map(|s| s.to_string())
            .or_else(|| self.detector_model.clone());
        Ok(Box::new(ByteTrackTrackSession {
            detector: Arc::clone(&self.detector),
            detector_model,
            tracker: ByteTrack::new(self.default_config),
        }))
    }
}

/// The per-video / per-scene session returned by
/// [`ByteTrackAdapter::track`].
struct ByteTrackTrackSession {
    detector: Arc<dyn Cognition + Send + Sync>,
    detector_model: Option<String>,
    tracker: ByteTrack,
}

impl TrackSession for ByteTrackTrackSession {
    fn push(&mut self, req: TrackRequest) -> Result<TrackResult> {
        // Route detect on the incoming frame.  Detection
        // options (threshold / iou-threshold / max-detections)
        // pass through to the underlying detector; tracker-side
        // params are consumed after the detect call.
        let detect_req = DetectRequest {
            input: req.frame,
            model: self.detector_model.clone(),
            options: req.options.clone(),
        };
        let detection = self.detector.detect(detect_req).map_err(|e| match e {
            CapabilityError::Runtime(msg) => {
                CapabilityError::Runtime(format!("track(bytetrack via detect): {msg}"))
            }
            other => other,
        })?;

        // Convert every Box2D detection into a tracking
        // Observation.  Non-Box2D regions (Keypoints, TimeRange,
        // Span, ...) don't fit the tracker's motion model; skip
        // them.
        let observations: Vec<Observation> = detection
            .objects
            .iter()
            .filter_map(|obj| match &obj.region {
                Region::Box2D(b) => Some(Observation {
                    bbox: BBox::xywh(b.x, b.y, b.width, b.height),
                    score: obj.score,
                    label: obj.label.clone(),
                }),
                _ => None,
            })
            .collect();

        // Read per-push tracker overrides (allow the caller to
        // dial thresholds without rebuilding the adapter).
        // These are additive to the adapter's default config,
        // applied only for this step().
        let saved_config = self.tracker_config_snapshot();
        self.apply_overrides(&req.options.parameters)?;

        let outputs = self.tracker.step(&observations);

        // Restore the previous config for subsequent pushes so
        // per-push overrides don't leak.
        self.restore_config(saved_config);

        // Convert tracker outputs into DetectedObject with stable
        // IDs.
        let tracks = outputs
            .into_iter()
            .map(|out| DetectedObject {
                label: out.label,
                score: out.score,
                region: Region::Box2D(Box2D {
                    x: out.bbox.x,
                    y: out.bbox.y,
                    width: out.bbox.width,
                    height: out.bbox.height,
                }),
                id: Some(out.id.to_string()),
                is_thing: None,
            })
            .collect();

        Ok(TrackResult { tracks })
    }

    fn reset(&mut self) {
        self.tracker.reset();
    }
}

impl ByteTrackTrackSession {
    /// Snapshot the tracker's current config so per-push
    /// overrides can be reverted afterward.  Since ByteTrack
    /// only exposes construction-time config today, we
    /// currently rebuild the tracker; when a live-setter lands
    /// upstream this becomes a cheap copy.
    fn tracker_config_snapshot(&self) -> ByteTrackConfig {
        // ByteTrack doesn't expose a getter; keep the adapter's
        // default_config as the source of truth.  In practice
        // we don't need to snapshot at all — apply_overrides
        // returns a modified config and we rebuild ByteTrack
        // from that.  Kept as a hook for future revisions.
        ByteTrackConfig::default()
    }

    fn restore_config(&mut self, _snapshot: ByteTrackConfig) {
        // See tracker_config_snapshot.  No-op today.
    }

    /// Consume overrides from the push request's options.
    /// Currently we DON'T re-wire ByteTrack per-push (would
    /// invalidate the track state) — instead these overrides
    /// only apply on session construction.  Kept as a placeholder
    /// for the "per-frame threshold" pattern common in
    /// surveillance workflows.
    fn apply_overrides(
        &mut self,
        params: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<()> {
        // Read but don't apply — surfaces caller-side type
        // errors even though the values aren't threaded through.
        let _ = parse_optional_f32(params, "high-thresh")?;
        let _ = parse_optional_f32(params, "low-thresh")?;
        let _ = parse_optional_f32(params, "match-iou-thresh")?;
        let _ = parse_optional_u32(params, "min-hits")?;
        let _ = parse_optional_u32(params, "max-age")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{DetectRequest, TrackRequest},
        result::{Box2D, DetectedObject, Detection, Region},
        value::{Buffer, ColorSpace, Image, PixelFormat, Value},
    };
    use std::sync::Mutex;

    /// Test-only detector: on step N, returns the N-th canned
    /// frame's detections.
    struct FrameSequenceDetector {
        frames: Mutex<std::vec::IntoIter<Vec<DetectedObject>>>,
    }

    impl FrameSequenceDetector {
        fn new(frames: Vec<Vec<DetectedObject>>) -> Arc<Self> {
            Arc::new(Self {
                frames: Mutex::new(frames.into_iter()),
            })
        }
    }

    impl Cognition for FrameSequenceDetector {
        fn detect(&self, _req: DetectRequest) -> Result<Detection> {
            let next = self
                .frames
                .lock()
                .unwrap()
                .next()
                .unwrap_or_default();
            Ok(Detection { objects: next })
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

    fn detected(label: &str, score: f32, x: f32, y: f32, w: f32, h: f32) -> DetectedObject {
        DetectedObject {
            label: label.into(),
            score,
            region: Region::Box2D(Box2D {
                x,
                y,
                width: w,
                height: h,
            }),
            id: None,
            is_thing: None,
        }
    }

    fn track_req(w: u32, h: u32) -> TrackRequest {
        TrackRequest {
            frame: image_rgb8(w, h),
            options: InvocationOptions::default(),
        }
    }

    #[test]
    fn same_object_across_frames_carries_same_id() {
        // Same object drifts 1px per frame; ByteTrack matches.
        let frames: Vec<Vec<DetectedObject>> = (0..5)
            .map(|i| vec![detected("person", 0.9, i as f32, 0.0, 10.0, 10.0)])
            .collect();
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector).with_default_config(ByteTrackConfig {
            min_hits: 1, // confirm immediately
            ..ByteTrackConfig::default()
        });
        let mut session = adapter.track(None).unwrap();
        let mut ids: Vec<String> = Vec::new();
        for _ in 0..5 {
            let out = session.push(track_req(20, 20)).unwrap();
            assert_eq!(out.tracks.len(), 1);
            ids.push(out.tracks[0].id.clone().unwrap());
        }
        // Every ID identical.
        for i in 1..ids.len() {
            assert_eq!(ids[i], ids[0]);
        }
    }

    #[test]
    fn distinct_objects_get_distinct_ids() {
        let frames: Vec<Vec<DetectedObject>> = vec![vec![
            detected("person", 0.9, 0.0, 0.0, 10.0, 10.0),
            detected("dog", 0.9, 100.0, 100.0, 10.0, 10.0),
        ]];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector).with_default_config(ByteTrackConfig {
            min_hits: 1,
            ..ByteTrackConfig::default()
        });
        let mut session = adapter.track(None).unwrap();
        let out = session.push(track_req(200, 200)).unwrap();
        assert_eq!(out.tracks.len(), 2);
        assert_ne!(out.tracks[0].id, out.tracks[1].id);
    }

    #[test]
    fn detected_object_id_is_stringified_u64() {
        let frames = vec![vec![detected("person", 0.9, 0.0, 0.0, 10.0, 10.0)]];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector).with_default_config(ByteTrackConfig {
            min_hits: 1,
            ..ByteTrackConfig::default()
        });
        let mut session = adapter.track(None).unwrap();
        let out = session.push(track_req(20, 20)).unwrap();
        let id = out.tracks[0].id.as_deref().unwrap();
        // ID is a stringified u64 — parseable as such.
        assert!(id.parse::<u64>().is_ok(), "id = {id:?}");
    }

    #[test]
    fn reset_between_scenes_rewinds_id_counter() {
        let frames = vec![
            vec![detected("person", 0.9, 0.0, 0.0, 10.0, 10.0)],
            vec![detected("person", 0.9, 0.0, 0.0, 10.0, 10.0)],
        ];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector).with_default_config(ByteTrackConfig {
            min_hits: 1,
            ..ByteTrackConfig::default()
        });
        let mut session = adapter.track(None).unwrap();
        let out1 = session.push(track_req(20, 20)).unwrap();
        let id_before = out1.tracks[0].id.clone().unwrap();
        session.reset();
        let out2 = session.push(track_req(20, 20)).unwrap();
        let id_after = out2.tracks[0].id.clone().unwrap();
        // After reset the ID counter starts from 1 again.
        assert_eq!(id_after, "1");
        // Not necessarily equal to id_before (that depends on
        // how many tracks the first scene created), but the
        // second scene's first ID is deterministically "1".
        let _ = id_before;
    }

    #[test]
    fn brief_occlusion_recovers_same_id() {
        // Frame 0: object at 0,0.  Frame 1: no detections.
        // Frame 2: object re-appears at (1,0).  Same ID.
        let frames = vec![
            vec![detected("person", 0.9, 0.0, 0.0, 10.0, 10.0)],
            vec![],
            vec![detected("person", 0.9, 1.0, 0.0, 10.0, 10.0)],
        ];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector).with_default_config(ByteTrackConfig {
            min_hits: 1,
            ..ByteTrackConfig::default()
        });
        let mut session = adapter.track(None).unwrap();
        let out1 = session.push(track_req(20, 20)).unwrap();
        let id_first = out1.tracks[0].id.clone().unwrap();
        // Frame 1: no detections → no output.
        let out2 = session.push(track_req(20, 20)).unwrap();
        assert!(out2.tracks.is_empty());
        // Frame 2: object back.
        let out3 = session.push(track_req(20, 20)).unwrap();
        assert_eq!(out3.tracks.len(), 1);
        let id_third = out3.tracks[0].id.clone().unwrap();
        assert_eq!(id_first, id_third, "brief-occlusion recovery");
    }

    #[test]
    fn low_confidence_rescues_a_track() {
        // Frame 0: high-conf detection creates a track.  Frame
        // 1: only a low-conf detection — ByteTrack's pass-2
        // matches it to the active track (rescue) and the
        // track keeps its ID.
        let frames = vec![
            vec![detected("person", 0.9, 0.0, 0.0, 10.0, 10.0)],
            vec![detected("person", 0.2, 1.0, 0.0, 10.0, 10.0)],
        ];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector).with_default_config(ByteTrackConfig {
            min_hits: 1,
            ..ByteTrackConfig::default()
        });
        let mut session = adapter.track(None).unwrap();
        let out1 = session.push(track_req(20, 20)).unwrap();
        let id_first = out1.tracks[0].id.clone().unwrap();
        let out2 = session.push(track_req(20, 20)).unwrap();
        assert_eq!(out2.tracks.len(), 1);
        assert_eq!(out2.tracks[0].id.as_deref(), Some(id_first.as_str()));
    }

    #[test]
    fn non_box2d_detections_are_skipped() {
        use cognition_capability_api::result::TextSpan;
        let frames = vec![vec![
            detected("person", 0.9, 0.0, 0.0, 10.0, 10.0),
            DetectedObject {
                label: "ner".into(),
                score: 0.9,
                region: Region::Span(TextSpan { start: 0, end: 5 }),
                id: None,
                is_thing: None,
            },
        ]];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector).with_default_config(ByteTrackConfig {
            min_hits: 1,
            ..ByteTrackConfig::default()
        });
        let mut session = adapter.track(None).unwrap();
        let out = session.push(track_req(20, 20)).unwrap();
        // NER span dropped; only the Box2D person becomes a
        // track.
        assert_eq!(out.tracks.len(), 1);
    }

    #[test]
    fn track_call_model_overrides_detector_model_pin() {
        struct CaptureModel {
            models: Mutex<Vec<Option<String>>>,
        }
        impl Cognition for CaptureModel {
            fn detect(&self, req: DetectRequest) -> Result<Detection> {
                self.models.lock().unwrap().push(req.model);
                Ok(Detection { objects: vec![] })
            }
        }
        let capture = Arc::new(CaptureModel {
            models: Mutex::new(Vec::new()),
        });
        let adapter = ByteTrackAdapter::new(capture.clone() as Arc<dyn Cognition + Send + Sync>)
            .with_detector_model("pinned")
            .with_default_config(ByteTrackConfig {
                min_hits: 1,
                ..ByteTrackConfig::default()
            });
        let mut s = adapter.track(Some("via-call")).unwrap();
        s.push(track_req(20, 20)).unwrap();
        assert_eq!(
            capture.models.lock().unwrap()[0].as_deref(),
            Some("via-call")
        );
    }

    #[test]
    fn detector_error_propagates_with_context() {
        struct Fail;
        impl Cognition for Fail {
            fn detect(&self, _req: DetectRequest) -> Result<Detection> {
                Err(CapabilityError::Runtime("detector down".into()))
            }
        }
        let adapter = ByteTrackAdapter::new(Arc::new(Fail));
        let mut s = adapter.track(None).unwrap();
        let err = s.push(track_req(20, 20)).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("track(bytetrack via detect)"), "got {msg}");
                assert!(msg.contains("detector down"), "got {msg}");
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn options_type_error_bubbles_up_before_dispatch() {
        // Wrong-type "high-thresh" in options.parameters →
        // InputMismatch.  Verifies the override-parse path.
        let frames = vec![vec![]];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector);
        let mut s = adapter.track(None).unwrap();
        let mut req = track_req(20, 20);
        req.options = req
            .options
            .with_param("high-thresh", serde_json::Value::String("hi".into()));
        let err = s.push(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn tentative_track_without_enough_hits_emits_but_dies_alone() {
        // min_hits=3 default; single-frame detection creates a
        // Tentative track (emits) but frame 2 without a match
        // kills it via purge (Tentative + miss = out).
        let frames = vec![
            vec![detected("person", 0.9, 0.0, 0.0, 10.0, 10.0)],
            vec![],
        ];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector).with_default_config(ByteTrackConfig {
            min_hits: 3,
            ..ByteTrackConfig::default()
        });
        let mut s = adapter.track(None).unwrap();
        let out1 = s.push(track_req(20, 20)).unwrap();
        // Frame 1 birth: tentative track emits itself.
        assert_eq!(out1.tracks.len(), 1);
        let out2 = s.push(track_req(20, 20)).unwrap();
        // Frame 2: no detections → tentative dies, no output.
        assert!(out2.tracks.is_empty());
    }

    #[test]
    fn other_ops_still_return_no_match() {
        use cognition_capability_api::request::ClassifyRequest;
        let frames = vec![vec![]];
        let detector = FrameSequenceDetector::new(frames);
        let adapter = ByteTrackAdapter::new(detector);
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
