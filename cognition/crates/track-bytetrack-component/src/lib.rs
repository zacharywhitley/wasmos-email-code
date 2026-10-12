// ByteTrack composed track-session semantic guest.  Imports
// `tegmentum:ai/vision.detect` and exports the resource-based
// `tegmentum:ai/track-session` interface.
//
// The `session` resource holds ByteTrack state across pushes;
// `session.push` runs one detect + tracker pass on the incoming
// frame; `session.reset` clears the tracker.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "track-bytetrack",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use std::cell::RefCell;

use bindings::exports::tegmentum::ai::track_session::{
    self as session_ns, BoundingBox, Guest, GuestSession, Image, ImageFormat, PushOptions,
    TrackError, TrackedObject,
};
use bindings::tegmentum::ai::vision as vision_ns;
use cognition_tracking_runtime::{
    restore_bytetrack, snapshot_bytetrack, BBox, ByteTrack, ByteTrackConfig, Observation,
    SnapshotError,
};

struct Component;

/// One tracker session.  Wraps a `ByteTrack` in a RefCell so
/// wit-bindgen's `&self` methods can advance the tracker state.
pub struct SessionState {
    tracker: RefCell<ByteTrack>,
    #[allow(dead_code)]
    model_hint: String,
}

impl SessionState {
    fn new(model_hint: String) -> Self {
        Self {
            tracker: RefCell::new(ByteTrack::new(ByteTrackConfig::default())),
            model_hint,
        }
    }
}

impl Guest for Component {
    type Session = SessionState;

    fn open(model: String) -> Result<session_ns::Session, TrackError> {
        Ok(session_ns::Session::new(SessionState::new(model)))
    }
}

impl GuestSession for SessionState {
    fn push(
        &self,
        frame: Image,
        options: Option<PushOptions>,
    ) -> Result<Vec<TrackedObject>, TrackError> {
        if frame.data.is_empty() {
            return Err(TrackError::InvalidInput("frame bytes empty".into()));
        }
        let (frame_w, frame_h) = read_dims(&frame.data, frame.format)?;
        if frame_w == 0 || frame_h == 0 {
            return Err(TrackError::InvalidInput(format!(
                "frame has zero dim: {frame_w}x{frame_h}"
            )));
        }

        let confidence_threshold = options.as_ref().and_then(|o| o.confidence_threshold);
        let match_iou_threshold = options.as_ref().and_then(|o| o.match_iou_threshold);
        let max_tracks = options.as_ref().and_then(|o| o.max_tracks);

        // Forward the frame + a detection-options record to the
        // vision seam.  Score threshold flows through as
        // `confidence-threshold` (vision.wit's name for the same
        // knob).
        let vision_image = vision_ns::Image {
            data: frame.data.clone(),
            format: match frame.format {
                ImageFormat::Jpeg => vision_ns::ImageFormat::Jpeg,
                ImageFormat::Png => vision_ns::ImageFormat::Png,
                ImageFormat::Webp => vision_ns::ImageFormat::Webp,
            },
        };
        let detect_options = vision_ns::DetectionOptions {
            confidence_threshold,
            iou_threshold: None,
            max_detections: max_tracks,
        };
        let detections = vision_ns::detect(&vision_image, Some(detect_options)).map_err(|e| {
            match e {
                vision_ns::VisionError::InvalidInput(s) => TrackError::InvalidInput(s),
                vision_ns::VisionError::UnsupportedFormat(s) => {
                    TrackError::UnsupportedFormat(s)
                }
                vision_ns::VisionError::InferenceFailed(s) => TrackError::InferenceFailed(s),
                vision_ns::VisionError::Unsupported(s) => TrackError::Unsupported(s),
            }
        })?;

        // Denormalise + build observations.
        let observations: Vec<Observation> = detections
            .iter()
            .map(|d| Observation {
                bbox: BBox::xywh(
                    d.box_.x * frame_w as f32,
                    d.box_.y * frame_h as f32,
                    d.box_.width * frame_w as f32,
                    d.box_.height * frame_h as f32,
                ),
                score: d.confidence,
                label: d.label.clone(),
            })
            .collect();

        // Per-push tracker override — currently only the IoU
        // gate; other params (min-hits, max-age) are session-
        // scoped and set via ByteTrackConfig at construction.
        {
            let mut tracker = self.tracker.borrow_mut();
            if let Some(iou) = match_iou_threshold {
                tracker.config_mut().match_iou_thresh = iou;
            }
        }

        let outputs = self.tracker.borrow_mut().step(&observations);

        let tracks = outputs
            .into_iter()
            .map(|out| TrackedObject {
                id: out.id.to_string(),
                label: out.label,
                confidence: out.score,
                box_: BoundingBox {
                    x: out.bbox.x,
                    y: out.bbox.y,
                    width: out.bbox.width,
                    height: out.bbox.height,
                },
            })
            .collect();
        Ok(tracks)
    }

    fn reset(&self) {
        self.tracker.borrow_mut().reset();
    }

    /// Serialise the ByteTrack session (config + tracks + IDs +
    /// Kalman state) to opaque bytes via
    /// `cognition_tracking_runtime::snapshot_bytetrack`.  Round-
    /// trippable through [`Self::restore_state`] on the same
    /// implementation.
    fn save_state(&self) -> Vec<u8> {
        snapshot_bytetrack(&self.tracker.borrow())
    }

    fn restore_state(&self, state: Vec<u8>) -> Result<(), TrackError> {
        if state.is_empty() {
            return Ok(());
        }
        restore_bytetrack(&mut self.tracker.borrow_mut(), &state).map_err(snapshot_err_to_track)
    }
}

fn snapshot_err_to_track(err: SnapshotError) -> TrackError {
    match err {
        SnapshotError::BadMagic => TrackError::Unsupported(
            "restore-state: bytes are not a CTRK snapshot (magic mismatch)".into(),
        ),
        SnapshotError::UnsupportedVersion(v) => TrackError::Unsupported(format!(
            "restore-state: snapshot version {v} not supported by this reader"
        )),
        SnapshotError::UnsupportedVariant(v) => TrackError::Unsupported(format!(
            "restore-state: snapshot variant {v} belongs to a different tracker family"
        )),
        SnapshotError::Truncated(field) => {
            TrackError::InvalidInput(format!("restore-state: snapshot truncated at {field}"))
        }
        SnapshotError::InvalidField(field) => {
            TrackError::InvalidInput(format!("restore-state: snapshot has invalid {field}"))
        }
        SnapshotError::InvalidUtf8 => {
            TrackError::InvalidInput("restore-state: snapshot label is not UTF-8".into())
        }
    }
}

/// Read the encoded frame's dimensions from its header only —
/// cheap vs a full decode + into_rgb.  Used to denormalise the
/// vision.detect return boxes (which come in [0, 1] range per
/// `vision.wit`'s `bounding-box` doc-comment).
fn read_dims(data: &[u8], format: ImageFormat) -> Result<(u32, u32), TrackError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let reader = image::ImageReader::with_format(std::io::Cursor::new(data), format_enum);
    reader
        .into_dimensions()
        .map_err(|e| TrackError::InvalidInput(format!("read dims: {e}")))
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
