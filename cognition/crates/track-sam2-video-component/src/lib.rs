// SAM-2 video-mode composed track-session semantic guest.  Imports
// `tegmentum:ai/segment` (the SAM-2 sub-branch of the segment
// routing table pairs this with `segment-sam2-component`) and
// exports the resource-based `tegmentum:ai/track-session`.
//
// Per push:
//   1. read frame dims from the encoded header
//   2. call `segment(frame, {prompts: [grid(N)], mask-format:
//      bitmap})` — the underlying SAM-2 guest emits one mask per
//      grid point, thresholded at IoU_predictions
//   3. derive a tight axis-aligned bbox from each bitmap mask
//   4. feed observations into
//      `cognition_tracking_runtime::ByteTrack`
//   5. emit `tracked-object { id, label, confidence, box }` per
//      hit track this frame
//
// SAM-2's own memory-attention propagation across frames requires
// a different graph shape than the segment WIT exposes; the
// bbox-from-mask handoff here is the interim substrate.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "track-sam2-video",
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
use bindings::tegmentum::ai::segment as segment_ns;
use cognition_tracking_runtime::{
    restore_bytetrack, snapshot_bytetrack, BBox, ByteTrack, ByteTrackConfig, Observation,
    SnapshotError,
};

struct Component;

/// Default grid density for automatic-mask mode.  SAM-2's
/// everything-mode uses 32; a 16×16 grid balances coverage with
/// the per-frame decoder cost.  Callable via `push-options.
/// max-tracks` if a caller wants to cap density explicitly.
const DEFAULT_GRID_N: u32 = 16;

/// Score floor for mask acceptance.  The segment guest passes
/// this through as `segment-options.score-threshold`.
const DEFAULT_SCORE_THRESHOLD: f32 = 0.5;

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

        let confidence_threshold = options
            .as_ref()
            .and_then(|o| o.confidence_threshold)
            .unwrap_or(DEFAULT_SCORE_THRESHOLD);
        let match_iou_threshold = options.as_ref().and_then(|o| o.match_iou_threshold);
        let max_tracks = options.as_ref().and_then(|o| o.max_tracks);

        // Fan out into an NxN grid of positive-click prompts —
        // SAM-2's everything-mode shape.  `max-tracks` caps grid
        // density (larger N is more expensive per-frame).
        let grid_n = max_tracks
            .map(|n| {
                // Choose the largest square grid <= n.
                let root = (n as f32).sqrt().floor() as u32;
                root.max(1)
            })
            .unwrap_or(DEFAULT_GRID_N);

        let segment_image = segment_ns::Image {
            data: frame.data.clone(),
            format: match frame.format {
                ImageFormat::Jpeg => segment_ns::ImageFormat::Jpeg,
                ImageFormat::Png => segment_ns::ImageFormat::Png,
                ImageFormat::Webp => segment_ns::ImageFormat::Webp,
            },
        };
        let segment_options = segment_ns::SegmentOptions {
            prompts: vec![segment_ns::Prompt::Grid(grid_n)],
            mask_format: Some(segment_ns::MaskFormat::Bitmap),
            score_threshold: Some(confidence_threshold),
        };
        let segment_results = segment_ns::segment(&segment_image, Some(&segment_options))
            .map_err(|e| match e {
                segment_ns::SegmentError::InvalidInput(s) => TrackError::InvalidInput(s),
                segment_ns::SegmentError::UnsupportedFormat(s) => {
                    TrackError::UnsupportedFormat(s)
                }
                segment_ns::SegmentError::InferenceFailed(s) => TrackError::InferenceFailed(s),
                segment_ns::SegmentError::Unsupported(s) => TrackError::Unsupported(s),
            })?;

        // Bbox from each bitmap mask.
        let mut observations = Vec::with_capacity(segment_results.len());
        for seg in &segment_results {
            let (bmap, mw, mh) = match &seg.mask {
                segment_ns::Mask::Bitmap(b) => (&b.data, b.width, b.height),
                _ => {
                    // The segment options asked for bitmap; a
                    // guest that returns a different variant is
                    // out of spec.  Skip such masks silently.
                    continue;
                }
            };
            if let Some(bbox) = bitmap_bbox(bmap, mw, mh) {
                observations.push(Observation {
                    bbox,
                    score: seg.score.unwrap_or(1.0),
                    label: seg.label.clone().unwrap_or_default(),
                });
            }
        }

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
        let _ = frame_w;
        let _ = frame_h;
        Ok(tracks)
    }

    fn reset(&self) {
        self.tracker.borrow_mut().reset();
    }

    /// Serialise the tracker's ByteTrack state via
    /// `cognition_tracking_runtime::snapshot_bytetrack`.  The
    /// SAM-2 memory-bank slot (per-track image_embed features
    /// from prior frames) rides in a future
    /// `VARIANT_SAM2_MEMORY` payload wrapping the same
    /// ByteTrack bytes; today's snapshots emit the plain
    /// ByteTrack variant.  Round-trippable through
    /// [`Self::restore_state`].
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

/// Compute the tight axis-aligned bounding box that contains
/// every non-zero pixel of a row-major mask bitmap.  Returns
/// `None` when the mask is empty.
fn bitmap_bbox(bitmap: &[u8], width: u32, height: u32) -> Option<BBox> {
    if bitmap.is_empty() || width == 0 || height == 0 {
        return None;
    }
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut any = false;
    for y in 0..height {
        for x in 0..width {
            if bitmap[(y * width + x) as usize] != 0 {
                any = true;
                if x < min_x {
                    min_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if x > max_x {
                    max_x = x;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }
    if !any {
        return None;
    }
    Some(BBox::xywh(
        min_x as f32,
        min_y as f32,
        (max_x - min_x + 1) as f32,
        (max_y - min_y + 1) as f32,
    ))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_bbox_empty_mask_returns_none() {
        let mask = vec![0u8; 4 * 4];
        assert!(bitmap_bbox(&mask, 4, 4).is_none());
    }

    #[test]
    fn bitmap_bbox_single_pixel_returns_1x1_box() {
        let mut mask = vec![0u8; 5 * 5];
        mask[2 * 5 + 3] = 1;
        let bb = bitmap_bbox(&mask, 5, 5).expect("single pixel yields a bbox");
        assert_eq!((bb.x, bb.y, bb.width, bb.height), (3.0, 2.0, 1.0, 1.0));
    }

    #[test]
    fn bitmap_bbox_ranges_over_extremes() {
        let w: u32 = 6;
        let h: u32 = 6;
        let mut mask = vec![0u8; (w * h) as usize];
        // TL (1,2) and BR (4,5) — bbox spans (1,2)..=(4,5).
        mask[(2 * w + 1) as usize] = 1;
        mask[(5 * w + 4) as usize] = 1;
        let bb = bitmap_bbox(&mask, w, h).unwrap();
        assert_eq!((bb.x, bb.y, bb.width, bb.height), (1.0, 2.0, 4.0, 4.0));
    }
}
