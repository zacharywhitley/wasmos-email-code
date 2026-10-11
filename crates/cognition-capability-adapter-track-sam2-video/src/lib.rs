//! Plan item 2c — SAM-2 video-mode-shaped tracker.
//!
//! Wraps a segmenter (via
//! [`cognition_capability_adapter_segment_composed::SegmentBackend`])
//! and emits `DetectedObject`s per segment with stable IDs
//! carried across frames.  Association is per-frame IoU on
//! mask bounding boxes — degenerate fallback when the segmenter
//! doesn't have temporal consistency baked in.  Real SAM-2
//! video-mode segmenters can pin identity themselves; the
//! adapter respects it either way.
//!
//! # Session semantics
//!
//! Each `TrackSession::push` segments the frame, computes each
//! mask's bounding box, and matches to the previous frame's
//! bounding boxes via IoU + Hungarian assignment (from
//! `cognition-tracking-runtime`).  Matched segments carry the
//! prior ID; unmatched segments get new IDs; segments lost this
//! frame drop from the session (SAM-2 video-mode's short-term
//! recovery is a backend concern, not this crate's).

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_core::{input_mismatch, parse_optional_f32, runtime};
use cognition_capability_adapter_segment_composed::{
    BackendImage, BackendMask, BackendSegment, SegmentBackend, SegmentPrompt,
};
use cognition_capability_api::{
    cognition::{TrackResult, TrackSession},
    request::TrackRequest,
    result::{Box2D, DetectedObject, Region},
    value::{PixelFormat, Value},
    CapabilityError, Cognition, Result,
};
use cognition_tracking_runtime::{hungarian, BBox};
use std::sync::Arc;

/// Adapter that implements [`Cognition::track`] as a SAM-2-style
/// video tracker over a segmenter.
pub struct Sam2VideoTrackAdapter {
    segmenter: Arc<dyn SegmentBackend + Send + Sync>,
    /// Default IoU threshold below which cross-frame matches are
    /// rejected — a segment falling below this stops carrying
    /// its ID (birth-new-track semantics).
    default_match_iou_thresh: f32,
}

impl Sam2VideoTrackAdapter {
    /// Construct from a caller-supplied segmenter.
    pub fn new(segmenter: Arc<dyn SegmentBackend + Send + Sync>) -> Self {
        Self {
            segmenter,
            default_match_iou_thresh: 0.3,
        }
    }

    /// Override the default cross-frame IoU threshold.
    #[must_use]
    pub fn with_match_iou_thresh(mut self, thresh: f32) -> Self {
        self.default_match_iou_thresh = thresh;
        self
    }
}

impl std::fmt::Debug for Sam2VideoTrackAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sam2VideoTrackAdapter")
            .field("default_match_iou_thresh", &self.default_match_iou_thresh)
            .finish_non_exhaustive()
    }
}

impl Cognition for Sam2VideoTrackAdapter {
    fn track(&self, _model: Option<&str>) -> Result<Box<dyn TrackSession + Send>> {
        Ok(Box::new(Sam2VideoSession {
            segmenter: Arc::clone(&self.segmenter),
            match_iou_thresh: self.default_match_iou_thresh,
            prior: Vec::new(),
            next_id: 1,
        }))
    }
}

/// One track carried across frames.
struct ActiveTrack {
    id: u64,
    label: Option<String>,
    score: Option<f32>,
    bbox: BBox,
}

/// The stateful session returned by
/// [`Sam2VideoTrackAdapter::track`].
struct Sam2VideoSession {
    segmenter: Arc<dyn SegmentBackend + Send + Sync>,
    match_iou_thresh: f32,
    prior: Vec<ActiveTrack>,
    next_id: u64,
}

impl TrackSession for Sam2VideoSession {
    fn push(&mut self, req: TrackRequest) -> Result<TrackResult> {
        let image = match req.frame {
            Value::Image(img) => img,
            other => {
                return Err(input_mismatch(format!(
                    "track(sam2-video): frame must be Value::Image; got {:?}",
                    other.modality()
                )));
            }
        };
        if image.format != PixelFormat::Rgb8 {
            return Err(input_mismatch(format!(
                "track(sam2-video): pixel format {:?} not supported; rgb8 only",
                image.format
            )));
        }
        let expected = (image.width as usize)
            .checked_mul(image.height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| input_mismatch("track(sam2-video): image dims overflow usize"))?;
        let bytes = image.data.as_bytes().ok_or_else(|| {
            input_mismatch("track(sam2-video): Buffer::External not resolvable")
        })?;
        if bytes.len() != expected {
            return Err(input_mismatch(format!(
                "track(sam2-video): image data length {} != width*height*3 = {expected}",
                bytes.len()
            )));
        }

        // Per-push override for the match IoU threshold, if the
        // caller wants to dial it per-frame.
        let match_iou = parse_optional_f32(&req.options.parameters, "match-iou-thresh")?
            .unwrap_or(self.match_iou_thresh);

        // No prompts wired at the adapter level yet — SAM-2's
        // video-mode automatic-mask path emits masks without
        // prompting.  A follow-on could plumb prompt state via
        // options.parameters["prompts"] (same shape as the
        // segment adapter uses).
        let prompts: Vec<SegmentPrompt> = Vec::new();

        let backend_image = BackendImage {
            pixels: bytes,
            width: image.width,
            height: image.height,
        };
        let raw_segments = self
            .segmenter
            .run(backend_image, &prompts)
            .map_err(|e| runtime(format!("track(sam2-video): {e}")))?;

        // Compute a bounding box per segment.
        let seg_boxes: Vec<(BackendSegment, BBox)> = raw_segments
            .into_iter()
            .filter_map(|seg| {
                mask_bbox(&seg.mask).map(|bb| (seg, bb))
            })
            .collect();

        // Match this frame's segments to prior segments via
        // Hungarian on 1 - IoU (cost) using the match_iou
        // threshold.
        let mut new_tracks: Vec<ActiveTrack> = Vec::with_capacity(seg_boxes.len());
        let (matched, unmatched_new) = if self.prior.is_empty() || seg_boxes.is_empty() {
            (Vec::new(), (0..seg_boxes.len()).collect::<Vec<_>>())
        } else {
            let sentinel = 100.0f32;
            let mut cost = vec![vec![sentinel; seg_boxes.len()]; self.prior.len()];
            for (i, prev) in self.prior.iter().enumerate() {
                for (j, (_, bb)) in seg_boxes.iter().enumerate() {
                    let iou = prev.bbox.iou(bb);
                    if iou >= match_iou {
                        cost[i][j] = 1.0 - iou;
                    }
                }
            }
            let pairs = hungarian(&cost);
            let mut real_pairs: Vec<(usize, usize)> = Vec::new();
            let mut matched_new: std::collections::HashSet<usize> =
                std::collections::HashSet::new();
            for (i, j) in pairs {
                if cost[i][j] >= sentinel {
                    continue;
                }
                real_pairs.push((i, j));
                matched_new.insert(j);
            }
            let unmatched_new: Vec<usize> = (0..seg_boxes.len())
                .filter(|j| !matched_new.contains(j))
                .collect();
            (real_pairs, unmatched_new)
        };

        // Build the track list for this frame: matched segments
        // carry prior IDs, unmatched get fresh IDs.
        let mut matched_by_new_idx: std::collections::HashMap<usize, usize> =
            std::collections::HashMap::new();
        for (i, j) in &matched {
            matched_by_new_idx.insert(*j, *i);
        }
        for (j, (seg, bbox)) in seg_boxes.iter().enumerate() {
            let id = match matched_by_new_idx.get(&j) {
                Some(&i) => self.prior[i].id,
                None => {
                    let id = self.next_id;
                    self.next_id += 1;
                    id
                }
            };
            new_tracks.push(ActiveTrack {
                id,
                label: seg.label.clone(),
                score: seg.score,
                bbox: *bbox,
            });
        }

        // Silence unused warning for unmatched_new — used
        // implicitly via matched_by_new_idx / new_tracks build.
        let _ = unmatched_new;

        // Prepare output before updating prior state.
        let tracks: Vec<DetectedObject> = new_tracks
            .iter()
            .map(|t| DetectedObject {
                label: t.label.clone().unwrap_or_else(|| "".to_string()),
                score: t.score.unwrap_or(0.0),
                region: Region::Box2D(Box2D {
                    x: t.bbox.x,
                    y: t.bbox.y,
                    width: t.bbox.width,
                    height: t.bbox.height,
                }),
                id: Some(t.id.to_string()),
                is_thing: None,
            })
            .collect();

        // Roll forward: this frame's tracks become the prior for
        // the next frame.
        self.prior = new_tracks;

        Ok(TrackResult { tracks })
    }

    fn reset(&mut self) {
        self.prior.clear();
        self.next_id = 1;
    }
}

/// Compute the axis-aligned bounding box of a mask.  Returns
/// `None` when the mask is empty (all zeros / all sub-threshold
/// / degenerate dimensions).
fn mask_bbox(mask: &BackendMask) -> Option<BBox> {
    match mask {
        BackendMask::Bitmap {
            data,
            width,
            height,
        } => bitmap_bbox(data, *width, *height),
        BackendMask::Tensor {
            data,
            width,
            height,
        } => {
            // Threshold at 0.5 for bbox extraction.
            let bits: Vec<u8> = data.iter().map(|s| if *s >= 0.5 { 1 } else { 0 }).collect();
            bitmap_bbox(&bits, *width, *height)
        }
    }
}

fn bitmap_bbox(data: &[u8], width: u32, height: u32) -> Option<BBox> {
    if width == 0 || height == 0 {
        return None;
    }
    let mut x0 = width;
    let mut y0 = height;
    let mut x1 = 0u32;
    let mut y1 = 0u32;
    let mut any = false;
    for y in 0..height {
        for x in 0..width {
            let idx = (y as usize) * (width as usize) + (x as usize);
            if idx < data.len() && data[idx] > 0 {
                any = true;
                if x < x0 {
                    x0 = x;
                }
                if y < y0 {
                    y0 = y;
                }
                if x > x1 {
                    x1 = x;
                }
                if y > y1 {
                    y1 = y;
                }
            }
        }
    }
    if !any {
        return None;
    }
    Some(BBox::xywh(
        x0 as f32,
        y0 as f32,
        (x1 - x0 + 1) as f32,
        (y1 - y0 + 1) as f32,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{ClassifyRequest, TrackRequest},
        value::{Buffer, ColorSpace, Image, PixelFormat, Text},
    };
    use std::sync::Mutex;

    struct SequenceSegmenter {
        frames: Mutex<std::vec::IntoIter<Vec<BackendSegment>>>,
    }

    impl SequenceSegmenter {
        fn new(frames: Vec<Vec<BackendSegment>>) -> Arc<Self> {
            Arc::new(Self {
                frames: Mutex::new(frames.into_iter()),
            })
        }
    }

    impl SegmentBackend for SequenceSegmenter {
        fn run(
            &self,
            _image: BackendImage<'_>,
            _prompts: &[SegmentPrompt],
        ) -> core::result::Result<Vec<BackendSegment>, String> {
            let next = self
                .frames
                .lock()
                .unwrap()
                .next()
                .unwrap_or_default();
            // Clone the segs.
            let mut out = Vec::with_capacity(next.len());
            for s in &next {
                out.push(BackendSegment {
                    label: s.label.clone(),
                    score: s.score,
                    is_thing: s.is_thing,
                    mask: match &s.mask {
                        BackendMask::Bitmap {
                            data,
                            width,
                            height,
                        } => BackendMask::Bitmap {
                            data: data.clone(),
                            width: *width,
                            height: *height,
                        },
                        BackendMask::Tensor {
                            data,
                            width,
                            height,
                        } => BackendMask::Tensor {
                            data: data.clone(),
                            width: *width,
                            height: *height,
                        },
                    },
                });
            }
            Ok(out)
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

    /// Bitmap seg with a single connected block at (x0, y0) of
    /// size (bw, bh).  Total image is (w x h).
    fn block_seg(
        label: &str,
        score: f32,
        w: u32,
        h: u32,
        x0: u32,
        y0: u32,
        bw: u32,
        bh: u32,
    ) -> BackendSegment {
        let mut data = vec![0u8; (w * h) as usize];
        for y in y0..(y0 + bh).min(h) {
            for x in x0..(x0 + bw).min(w) {
                data[(y as usize) * (w as usize) + (x as usize)] = 1;
            }
        }
        BackendSegment {
            label: Some(label.into()),
            score: Some(score),
            is_thing: None,
            mask: BackendMask::Bitmap {
                data,
                width: w,
                height: h,
            },
        }
    }

    fn track_req(w: u32, h: u32) -> TrackRequest {
        TrackRequest {
            frame: image_rgb8(w, h),
            options: InvocationOptions::default(),
        }
    }

    #[test]
    fn same_segment_across_frames_keeps_same_id() {
        // Frame 1: block at (2, 2) size 3x3.  Frame 2: same
        // block moved +1 pixel.  Should match via IoU.
        let frames = vec![
            vec![block_seg("cat", 0.9, 10, 10, 2, 2, 3, 3)],
            vec![block_seg("cat", 0.9, 10, 10, 3, 2, 3, 3)],
        ];
        let seg = SequenceSegmenter::new(frames);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        let out1 = s.push(track_req(10, 10)).unwrap();
        let id1 = out1.tracks[0].id.clone().unwrap();
        let out2 = s.push(track_req(10, 10)).unwrap();
        assert_eq!(out2.tracks.len(), 1);
        assert_eq!(out2.tracks[0].id.as_deref(), Some(id1.as_str()));
    }

    #[test]
    fn moving_segment_beyond_iou_thresh_gets_new_id() {
        // Frame 1: block at (0, 0) size 3x3.  Frame 2: block
        // jumped far away (no overlap).  New ID.
        let frames = vec![
            vec![block_seg("cat", 0.9, 20, 20, 0, 0, 3, 3)],
            vec![block_seg("cat", 0.9, 20, 20, 15, 15, 3, 3)],
        ];
        let seg = SequenceSegmenter::new(frames);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        let out1 = s.push(track_req(20, 20)).unwrap();
        let id1 = out1.tracks[0].id.clone().unwrap();
        let out2 = s.push(track_req(20, 20)).unwrap();
        assert_ne!(out2.tracks[0].id.as_deref(), Some(id1.as_str()));
    }

    #[test]
    fn distinct_segments_get_distinct_ids() {
        let frames = vec![vec![
            block_seg("cat", 0.9, 20, 20, 0, 0, 3, 3),
            block_seg("dog", 0.9, 20, 20, 10, 10, 3, 3),
        ]];
        let seg = SequenceSegmenter::new(frames);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        let out = s.push(track_req(20, 20)).unwrap();
        assert_eq!(out.tracks.len(), 2);
        assert_ne!(out.tracks[0].id, out.tracks[1].id);
    }

    #[test]
    fn reset_rewinds_id_counter() {
        let frames = vec![
            vec![block_seg("a", 0.9, 10, 10, 0, 0, 3, 3)],
            vec![block_seg("a", 0.9, 10, 10, 0, 0, 3, 3)],
        ];
        let seg = SequenceSegmenter::new(frames);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        s.push(track_req(10, 10)).unwrap();
        s.reset();
        let out = s.push(track_req(10, 10)).unwrap();
        assert_eq!(out.tracks[0].id.as_deref(), Some("1"));
    }

    #[test]
    fn empty_segmentation_yields_empty_tracks() {
        let frames = vec![vec![]];
        let seg = SequenceSegmenter::new(frames);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        let out = s.push(track_req(10, 10)).unwrap();
        assert!(out.tracks.is_empty());
    }

    #[test]
    fn all_zero_mask_is_skipped() {
        let all_zero = BackendSegment {
            label: Some("empty".into()),
            score: Some(0.9),
            is_thing: None,
            mask: BackendMask::Bitmap {
                data: vec![0; 100],
                width: 10,
                height: 10,
            },
        };
        let seg = SequenceSegmenter::new(vec![vec![all_zero]]);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        let out = s.push(track_req(10, 10)).unwrap();
        // Empty-mask segment produces no bbox → dropped.
        assert!(out.tracks.is_empty());
    }

    #[test]
    fn box2d_reflects_mask_extent() {
        // 3x3 block at (2, 2) → box2d (x=2, y=2, w=3, h=3).
        let frames = vec![vec![block_seg("a", 0.9, 10, 10, 2, 2, 3, 3)]];
        let seg = SequenceSegmenter::new(frames);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        let out = s.push(track_req(10, 10)).unwrap();
        match &out.tracks[0].region {
            Region::Box2D(b) => {
                assert_eq!(b.x, 2.0);
                assert_eq!(b.y, 2.0);
                assert_eq!(b.width, 3.0);
                assert_eq!(b.height, 3.0);
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn match_iou_thresh_option_overrides_default() {
        // Frame 1 + frame 2 with tiny overlap (below default
        // 0.3 threshold but above a lowered 0.05 threshold).
        // With the lowered threshold, same ID; with the
        // default, new ID.
        // Blocks: frame1 = (0,0,4,4); frame2 = (3,0,4,4).
        // Overlap = 1x4 = 4; union = 4x4 + 4x4 - 4 = 28.
        // IoU = 4/28 ≈ 0.14.
        let frames1 = vec![
            vec![block_seg("a", 0.9, 20, 20, 0, 0, 4, 4)],
            vec![block_seg("a", 0.9, 20, 20, 3, 0, 4, 4)],
        ];
        let seg = SequenceSegmenter::new(frames1);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        let out1 = s.push(track_req(20, 20)).unwrap();
        let id1 = out1.tracks[0].id.clone().unwrap();
        // Second push with match-iou-thresh lowered to 0.1.
        let mut req = track_req(20, 20);
        req.options = req
            .options
            .with_param("match-iou-thresh", serde_json::Value::from(0.1));
        let out2 = s.push(req).unwrap();
        assert_eq!(out2.tracks[0].id.as_deref(), Some(id1.as_str()));
    }

    #[test]
    fn non_image_frame_rejected() {
        let seg = SequenceSegmenter::new(vec![vec![]]);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let mut s = adapter.track(None).unwrap();
        let err = s
            .push(TrackRequest {
                frame: Value::Text(Text {
                    content: "x".into(),
                    language: None,
                }),
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn segmenter_error_becomes_runtime() {
        struct Fail;
        impl SegmentBackend for Fail {
            fn run(
                &self,
                _image: BackendImage<'_>,
                _prompts: &[SegmentPrompt],
            ) -> core::result::Result<Vec<BackendSegment>, String> {
                Err("crash".into())
            }
        }
        let adapter = Sam2VideoTrackAdapter::new(Arc::new(Fail));
        let mut s = adapter.track(None).unwrap();
        let err = s.push(track_req(10, 10)).unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("track(sam2-video)"), "got {msg}");
                assert!(msg.contains("crash"), "got {msg}");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let seg = SequenceSegmenter::new(vec![vec![]]);
        let adapter = Sam2VideoTrackAdapter::new(seg);
        let err = adapter
            .classify(ClassifyRequest {
                input: image_rgb8(10, 10),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }
}
