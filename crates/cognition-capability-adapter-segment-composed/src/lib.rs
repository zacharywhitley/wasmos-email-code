//! Plan item 1a — real substrate segment adapter.
//!
//! Wraps a SAM / SAM-2 / U-Net-family segmenter via a pluggable
//! [`SegmentBackend`] trait.  Callers supply the backend; the
//! adapter handles prompt parsing, mask-format routing, and
//! Value::Image validation.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_core::{input_mismatch, parse_optional_string, runtime};
use cognition_capability_api::{
    request::SegmentRequest,
    result::{Mask, Region, Segment, Segmentation},
    value::{Buffer, PixelFormat, Tensor, Value},
    CapabilityError, Cognition, Result,
};

/// Prompt shapes SAM-family models accept.
#[derive(Debug, Clone, PartialEq)]
pub enum SegmentPrompt {
    /// Positive click at `(x, y)`.
    Point {
        /// Pixel-space X.
        x: f32,
        /// Pixel-space Y.
        y: f32,
        /// `true` for a positive click, `false` for negative
        /// (exclusion).  Matches SAM's binary label channel.
        positive: bool,
    },
    /// Bounding box prompt in pixel space.
    Box {
        /// Left edge (x-min).
        x: f32,
        /// Top edge (y-min).
        y: f32,
        /// Box width.
        width: f32,
        /// Box height.
        height: f32,
    },
    /// Automatic grid of points across the image (parameter is
    /// grid density along each axis — 32 means 32x32 = 1024
    /// prompts).  SAM's "everything mode" analogue.
    Grid {
        /// Grid density along each axis.
        density: u32,
    },
}

/// Mask emission format the caller wants.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SegmentMaskFormat {
    /// Dense binary bitmap.
    Bitmap,
    /// COCO run-length encoding.
    Rle,
    /// Vector polygon.
    Polygon,
    /// Raw score map as f32 tensor.
    Tensor,
}

/// Output shape a `SegmentBackend::run` produces.  Each entry
/// is one segmented instance / region.
pub struct BackendSegment {
    /// Optional class label.
    pub label: Option<String>,
    /// Optional confidence score.
    pub score: Option<f32>,
    /// Panoptic-segmentation "thing" vs. "stuff" flag.  Backends
    /// that emit both instance and region segments (Mask2Former
    /// panoptic mode, Meta's Mask2Former-Panoptic export) set
    /// this per-segment; semantic-seg-only and prompt-driven
    /// backends leave it `None`.  Passes through to the emitted
    /// `Segment.is_thing`.
    pub is_thing: Option<bool>,
    /// Mask data — the backend's native emission format.
    pub mask: BackendMask,
}

/// Native mask emission from a backend.
pub enum BackendMask {
    /// Dense binary bitmap.  One byte per pixel; non-zero = mask
    /// member.  Length equals `width * height`.
    Bitmap {
        /// Row-major bitmap bytes.
        data: Vec<u8>,
        /// Mask width.
        width: u32,
        /// Mask height.
        height: u32,
    },
    /// Raw float score map.  Length equals `width * height`.
    Tensor {
        /// Row-major float scores.
        data: Vec<f32>,
        /// Mask width.
        width: u32,
        /// Mask height.
        height: u32,
    },
}

/// Zero-copy view of the caller-supplied Rgb8 image.
#[derive(Debug, Clone, Copy)]
pub struct BackendImage<'a> {
    /// Raw pixel bytes, row-major, Rgb8 layout.
    pub pixels: &'a [u8],
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// The concrete segmentation substrate behind
/// [`ComposedSegmentAdapter`].
pub trait SegmentBackend: Send + Sync {
    /// Run segmentation on the image with the caller-supplied
    /// prompts.  Backends without a prompt encoder ignore the
    /// prompts arg (returns semantic-seg-shaped output).
    fn run(
        &self,
        image: BackendImage<'_>,
        prompts: &[SegmentPrompt],
    ) -> core::result::Result<Vec<BackendSegment>, String>;
}

/// Adapter that implements [`Cognition::segment`] via a
/// pluggable [`SegmentBackend`].
pub struct ComposedSegmentAdapter {
    backend: Box<dyn SegmentBackend>,
}

impl ComposedSegmentAdapter {
    /// Construct from a caller-supplied backend.
    pub fn new(backend: Box<dyn SegmentBackend>) -> Self {
        Self { backend }
    }
}

impl std::fmt::Debug for ComposedSegmentAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposedSegmentAdapter").finish_non_exhaustive()
    }
}

impl Cognition for ComposedSegmentAdapter {
    fn segment(&self, req: SegmentRequest) -> Result<Segmentation> {
        let image = match req.input {
            Value::Image(img) => img,
            other => {
                return Err(input_mismatch(format!(
                    "segment: this adapter requires Value::Image; got {:?}",
                    other.modality()
                )));
            }
        };
        if image.format != PixelFormat::Rgb8 {
            return Err(input_mismatch(format!(
                "segment: pixel format {:?} not supported; accepts rgb8 only",
                image.format
            )));
        }
        let expected = (image.width as usize)
            .checked_mul(image.height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| input_mismatch("segment: image dims overflow usize"))?;
        let bytes = image.data.as_bytes().ok_or_else(|| {
            input_mismatch("segment: Buffer::External not resolvable from the adapter")
        })?;
        if bytes.len() != expected {
            return Err(input_mismatch(format!(
                "segment: image data length {} != width*height*3 = {expected}",
                bytes.len()
            )));
        }

        let prompts = parse_prompts(&req.options.parameters)?;
        let mask_format = parse_mask_format(&req.options.parameters)?;

        let view = BackendImage {
            pixels: bytes,
            width: image.width,
            height: image.height,
        };
        let raw = self
            .backend
            .run(view, &prompts)
            .map_err(|e| runtime(format!("segment: {e}")))?;

        let segments = raw
            .into_iter()
            .map(|s| convert_segment(s, mask_format))
            .collect::<Result<Vec<_>>>()?;
        Ok(Segmentation { segments })
    }
}

fn parse_mask_format(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<SegmentMaskFormat> {
    let raw = parse_optional_string(params, "mask-format")?
        .unwrap_or_else(|| "bitmap".to_string());
    match raw.as_str() {
        "bitmap" => Ok(SegmentMaskFormat::Bitmap),
        "rle" => Ok(SegmentMaskFormat::Rle),
        "polygon" => Ok(SegmentMaskFormat::Polygon),
        "tensor" => Ok(SegmentMaskFormat::Tensor),
        other => Err(input_mismatch(format!(
            "segment: unknown mask-format {other:?}; expected: bitmap, rle, polygon, tensor"
        ))),
    }
}

fn parse_prompts(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<SegmentPrompt>> {
    let Some(raw) = params.get("prompts") else {
        return Ok(Vec::new());
    };
    let arr = raw.as_array().ok_or_else(|| {
        input_mismatch(format!(
            "segment: options.parameters[\"prompts\"] must be an array, got {raw:?}"
        ))
    })?;
    arr.iter().map(parse_one_prompt).collect()
}

fn parse_one_prompt(v: &serde_json::Value) -> Result<SegmentPrompt> {
    let obj = v.as_object().ok_or_else(|| {
        input_mismatch(format!("segment: prompt entry must be an object, got {v:?}"))
    })?;
    let kind = obj
        .get("kind")
        .and_then(|k| k.as_str())
        .ok_or_else(|| input_mismatch("segment: prompt.kind is required"))?;
    match kind {
        "point" => Ok(SegmentPrompt::Point {
            x: read_f32(obj, "x")?,
            y: read_f32(obj, "y")?,
            positive: obj
                .get("positive")
                .and_then(|b| b.as_bool())
                .unwrap_or(true),
        }),
        "box" => Ok(SegmentPrompt::Box {
            x: read_f32(obj, "x")?,
            y: read_f32(obj, "y")?,
            width: read_f32(obj, "width")?,
            height: read_f32(obj, "height")?,
        }),
        "grid" => {
            let density = obj
                .get("density")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| {
                    input_mismatch(
                        "segment: prompt kind=grid needs density: u32 >= 1",
                    )
                })?;
            if density == 0 {
                return Err(input_mismatch("segment: grid density must be >= 1"));
            }
            Ok(SegmentPrompt::Grid { density })
        }
        other => Err(input_mismatch(format!(
            "segment: unknown prompt kind {other:?}; expected: point, box, grid"
        ))),
    }
}

fn read_f32(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Result<f32> {
    let raw = obj.get(key).ok_or_else(|| {
        input_mismatch(format!("segment: prompt.{key} is required"))
    })?;
    let f = raw.as_f64().ok_or_else(|| {
        input_mismatch(format!(
            "segment: prompt.{key} must be a number, got {raw:?}"
        ))
    })?;
    Ok(f as f32)
}

fn convert_segment(seg: BackendSegment, target_format: SegmentMaskFormat) -> Result<Segment> {
    let mask = convert_mask(seg.mask, target_format)?;
    Ok(Segment {
        label: seg.label,
        score: seg.score,
        is_thing: seg.is_thing,
        mask,
    })
}

fn convert_mask(from: BackendMask, target: SegmentMaskFormat) -> Result<Mask> {
    match (from, target) {
        // Bitmap → Bitmap: direct passthrough.
        (
            BackendMask::Bitmap {
                data,
                width,
                height,
            },
            SegmentMaskFormat::Bitmap,
        ) => Ok(Mask::Bitmap {
            data: Buffer::from_vec(data),
            shape: vec![height, width],
        }),
        // Bitmap → RLE: encode via a simple run-length scheme.
        (
            BackendMask::Bitmap {
                data,
                width,
                height,
            },
            SegmentMaskFormat::Rle,
        ) => Ok(Mask::Rle {
            data: Buffer::from_vec(encode_rle_coco(&data, width, height)),
            encoding: "coco-uncompressed-rle".into(),
            shape: vec![height, width],
        }),
        // Bitmap → Polygon: hull-of-bounding-box approximation.
        // Real conversion would trace the mask border; the
        // adapter falls back to the enclosing box since that's
        // the safe minimum semantics.
        (
            BackendMask::Bitmap {
                data,
                width,
                height,
            },
            SegmentMaskFormat::Polygon,
        ) => {
            let (x0, y0, x1, y1) = bitmap_bbox(&data, width, height);
            Ok(Mask::Polygon(vec![vec![
                (x0 as f32, y0 as f32),
                (x1 as f32, y0 as f32),
                (x1 as f32, y1 as f32),
                (x0 as f32, y1 as f32),
            ]]))
        }
        // Bitmap → Tensor: promote each byte to 0.0/1.0.
        (
            BackendMask::Bitmap {
                data,
                width,
                height,
            },
            SegmentMaskFormat::Tensor,
        ) => {
            let scores: Vec<f32> = data.iter().map(|b| if *b > 0 { 1.0 } else { 0.0 }).collect();
            let mut bytes = Vec::with_capacity(scores.len() * 4);
            for f in &scores {
                bytes.extend_from_slice(&f.to_le_bytes());
            }
            Ok(Mask::Tensor(Tensor {
                data: Buffer::from_vec(bytes),
                dtype: "f32".into(),
                shape: vec![height as u64, width as u64],
            }))
        }
        // Tensor → Bitmap: threshold at 0.5.
        (
            BackendMask::Tensor {
                data,
                width,
                height,
            },
            SegmentMaskFormat::Bitmap,
        ) => {
            let bits: Vec<u8> = data.iter().map(|s| if *s >= 0.5 { 1 } else { 0 }).collect();
            Ok(Mask::Bitmap {
                data: Buffer::from_vec(bits),
                shape: vec![height, width],
            })
        }
        // Tensor → Tensor: direct passthrough as f32 LE.
        (
            BackendMask::Tensor {
                data,
                width,
                height,
            },
            SegmentMaskFormat::Tensor,
        ) => {
            let mut bytes = Vec::with_capacity(data.len() * 4);
            for f in &data {
                bytes.extend_from_slice(&f.to_le_bytes());
            }
            Ok(Mask::Tensor(Tensor {
                data: Buffer::from_vec(bytes),
                dtype: "f32".into(),
                shape: vec![height as u64, width as u64],
            }))
        }
        // Tensor → RLE / Polygon: threshold to bitmap first,
        // then reuse the bitmap converter recursively.
        (
            BackendMask::Tensor {
                data,
                width,
                height,
            },
            target @ (SegmentMaskFormat::Rle | SegmentMaskFormat::Polygon),
        ) => {
            let bits: Vec<u8> = data.iter().map(|s| if *s >= 0.5 { 1 } else { 0 }).collect();
            convert_mask(
                BackendMask::Bitmap {
                    data: bits,
                    width,
                    height,
                },
                target,
            )
        }
    }
}

/// Simple run-length encoding: alternating (value, run-length)
/// COCO uncompressed-RLE emission.  Column-major traversal, u32
/// LE run lengths alternating between 0-runs and 1-runs, always
/// starts with a 0-run (leading count is `0` when the first
/// column-major pixel is foreground).  Consumed by pycocotools's
/// `maskUtils.frPyObjects` after decoding to a run-count list
/// with `[height, width]` size.
fn encode_rle_coco(bytes: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || bytes.len() != w * h {
        return Vec::new();
    }
    let mut runs: Vec<u32> = Vec::new();
    let mut current: u8 = 0;
    let mut run: u32 = 0;
    for x in 0..w {
        for y in 0..h {
            let v: u8 = if bytes[y * w + x] != 0 { 1 } else { 0 };
            if v == current {
                run += 1;
            } else {
                runs.push(run);
                current ^= 1;
                run = 1;
            }
        }
    }
    runs.push(run);
    let mut out = Vec::with_capacity(runs.len() * 4);
    for r in runs {
        out.extend_from_slice(&r.to_le_bytes());
    }
    out
}

fn bitmap_bbox(data: &[u8], width: u32, height: u32) -> (u32, u32, u32, u32) {
    let mut x0 = width;
    let mut y0 = height;
    let mut x1 = 0u32;
    let mut y1 = 0u32;
    for y in 0..height {
        for x in 0..width {
            let idx = (y as usize) * (width as usize) + (x as usize);
            if idx < data.len() && data[idx] > 0 {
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
    if x0 > x1 || y0 > y1 {
        // Empty mask → return degenerate (0, 0, 0, 0) box.
        (0, 0, 0, 0)
    } else {
        (x0, y0, x1 + 1, y1 + 1)
    }
}

// Silence unused-warning when converting via
// Region-shaped input elsewhere (not currently used but kept
// as a reserved import for future extension).
#[allow(dead_code)]
fn _unused_region_import() -> Region {
    Region::Box2D(cognition_capability_api::result::Box2D {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::{ClassifyRequest, SegmentRequest},
        value::{Buffer, ColorSpace, Image, PixelFormat, Text},
    };
    use std::sync::Mutex;

    struct FixedBackend {
        segs: Vec<BackendSegment>,
        last_prompts: Mutex<Vec<SegmentPrompt>>,
    }

    impl FixedBackend {
        fn new(segs: Vec<BackendSegment>) -> Self {
            Self {
                segs,
                last_prompts: Mutex::new(Vec::new()),
            }
        }
    }

    impl SegmentBackend for FixedBackend {
        fn run(
            &self,
            _image: BackendImage<'_>,
            prompts: &[SegmentPrompt],
        ) -> core::result::Result<Vec<BackendSegment>, String> {
            *self.last_prompts.lock().unwrap() = prompts.to_vec();
            // Clone segs (BackendSegment doesn't derive Clone
            // by default; build fresh copies here).
            let mut out = Vec::with_capacity(self.segs.len());
            for s in &self.segs {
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

    fn bitmap_seg(label: &str, w: u32, h: u32, data: Vec<u8>) -> BackendSegment {
        BackendSegment {
            label: Some(label.into()),
            score: Some(0.9),
            is_thing: None,
            mask: BackendMask::Bitmap {
                data,
                width: w,
                height: h,
            },
        }
    }

    fn bitmap_seg_with_thing(
        label: &str,
        w: u32,
        h: u32,
        data: Vec<u8>,
        is_thing: bool,
    ) -> BackendSegment {
        BackendSegment {
            label: Some(label.into()),
            score: Some(0.9),
            is_thing: Some(is_thing),
            mask: BackendMask::Bitmap {
                data,
                width: w,
                height: h,
            },
        }
    }

    #[test]
    fn backend_is_thing_flag_passes_through_to_segment() {
        // Backend emits three segments: one thing (person),
        // one stuff (sky), one unspecified.  The adapter should
        // pass each is_thing value through untouched onto the
        // emitted Segment.is_thing.
        let backend = FixedBackend::new(vec![
            bitmap_seg_with_thing("person", 2, 2, vec![1, 1, 1, 1], true),
            bitmap_seg_with_thing("sky", 2, 2, vec![1, 1, 1, 1], false),
            bitmap_seg("misc", 2, 2, vec![1, 1, 1, 1]),
        ]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let out = adapter
            .segment(SegmentRequest {
                input: image_rgb8(2, 2),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.segments.len(), 3);
        assert_eq!(out.segments[0].is_thing, Some(true));
        assert_eq!(out.segments[1].is_thing, Some(false));
        assert_eq!(out.segments[2].is_thing, None);
    }

    #[test]
    fn default_mask_format_is_bitmap() {
        let backend = FixedBackend::new(vec![bitmap_seg("a", 2, 2, vec![1, 0, 0, 1])]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let out = adapter
            .segment(SegmentRequest {
                input: image_rgb8(2, 2),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.segments.len(), 1);
        match &out.segments[0].mask {
            Mask::Bitmap { shape, data } => {
                assert_eq!(shape, &vec![2, 2]);
                assert_eq!(data.len(), Some(4));
            }
            other => panic!("expected Bitmap, got {other:?}"),
        }
    }

    #[test]
    fn mask_format_rle_encodes_coco_uncompressed_runs() {
        // 4×1 bitmap: 1 1 1 0.  Column-major (only one row) gives
        // values 1, 1, 1, 0 → runs = [0, 3, 1].
        let backend = FixedBackend::new(vec![bitmap_seg("a", 4, 1, vec![1, 1, 1, 0])]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let mut req = SegmentRequest {
            input: image_rgb8(4, 1),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("mask-format", serde_json::Value::String("rle".into()));
        let out = adapter.segment(req).unwrap();
        match &out.segments[0].mask {
            Mask::Rle {
                encoding,
                shape,
                data,
            } => {
                assert_eq!(encoding, "coco-uncompressed-rle");
                assert_eq!(shape, &vec![1, 4]);
                // Decode + validate runs.
                let bytes = data.as_bytes().expect("rle payload is inline bytes");
                let runs: Vec<u32> = bytes
                    .chunks_exact(4)
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                assert_eq!(runs, vec![0, 3, 1]);
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn mask_format_polygon_emits_bounding_hull() {
        // Bitmap 4x4 with a 2x2 blob at (1, 1)-(2, 2).
        let bmp = vec![
            0, 0, 0, 0, //
            0, 1, 1, 0, //
            0, 1, 1, 0, //
            0, 0, 0, 0, //
        ];
        let backend = FixedBackend::new(vec![bitmap_seg("a", 4, 4, bmp)]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let mut req = SegmentRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param(
            "mask-format",
            serde_json::Value::String("polygon".into()),
        );
        let out = adapter.segment(req).unwrap();
        match &out.segments[0].mask {
            Mask::Polygon(rings) => {
                assert_eq!(rings.len(), 1);
                let ring = &rings[0];
                // Bounding box of the 2x2 blob at (1,1)-(2,2)
                // in the {x0, y0, x1, y1} = (1, 1, 3, 3)
                // shape (x1/y1 are exclusive).
                assert_eq!(ring[0], (1.0, 1.0));
                assert_eq!(ring[2], (3.0, 3.0));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn mask_format_tensor_promotes_binary_to_floats() {
        let backend = FixedBackend::new(vec![bitmap_seg("a", 2, 2, vec![1, 0, 0, 1])]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let mut req = SegmentRequest {
            input: image_rgb8(2, 2),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param(
            "mask-format",
            serde_json::Value::String("tensor".into()),
        );
        let out = adapter.segment(req).unwrap();
        match &out.segments[0].mask {
            Mask::Tensor(t) => {
                assert_eq!(t.shape, vec![2, 2]);
                assert_eq!(t.dtype, "f32");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn tensor_backend_output_thresholds_to_bitmap_at_0_5() {
        struct TensorBackend;
        impl SegmentBackend for TensorBackend {
            fn run(
                &self,
                _image: BackendImage<'_>,
                _prompts: &[SegmentPrompt],
            ) -> core::result::Result<Vec<BackendSegment>, String> {
                Ok(vec![BackendSegment {
                    label: None,
                    score: None,
                    is_thing: None,
                    mask: BackendMask::Tensor {
                        data: vec![0.9, 0.2, 0.55, 0.1],
                        width: 2,
                        height: 2,
                    },
                }])
            }
        }
        let adapter = ComposedSegmentAdapter::new(Box::new(TensorBackend));
        let out = adapter
            .segment(SegmentRequest {
                input: image_rgb8(2, 2),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        // Default mask-format = bitmap; 0.9 and 0.55 → 1, 0.2 and 0.1 → 0.
        match &out.segments[0].mask {
            Mask::Bitmap { data, shape } => {
                assert_eq!(shape, &vec![2, 2]);
                let bytes = data.as_bytes().unwrap();
                assert_eq!(bytes, &[1, 0, 1, 0]);
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn prompts_parsed_from_options_and_passed_to_backend() {
        use std::sync::Arc;
        let backend = Arc::new(FixedBackend::new(vec![]));
        struct Capture(Arc<FixedBackend>);
        impl SegmentBackend for Capture {
            fn run(
                &self,
                image: BackendImage<'_>,
                prompts: &[SegmentPrompt],
            ) -> core::result::Result<Vec<BackendSegment>, String> {
                self.0.run(image, prompts)
            }
        }
        let adapter = ComposedSegmentAdapter::new(Box::new(Capture(backend.clone())));
        let mut req = SegmentRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param(
            "prompts",
            serde_json::json!([
                {"kind":"point", "x": 1.5, "y": 2.0, "positive": true},
                {"kind":"box", "x": 0.0, "y": 0.0, "width": 4.0, "height": 4.0},
                {"kind":"grid", "density": 8},
            ]),
        );
        adapter.segment(req).unwrap();
        let prompts = backend.last_prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 3);
        matches!(prompts[0], SegmentPrompt::Point { .. });
        matches!(prompts[1], SegmentPrompt::Box { .. });
        matches!(prompts[2], SegmentPrompt::Grid { density: 8 });
    }

    #[test]
    fn prompt_kind_unknown_rejected() {
        let backend = FixedBackend::new(vec![]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let mut req = SegmentRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param(
            "prompts",
            serde_json::json!([{"kind":"lasso"}]),
        );
        let err = adapter.segment(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn prompt_missing_coordinate_rejected() {
        let backend = FixedBackend::new(vec![]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let mut req = SegmentRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param(
            "prompts",
            serde_json::json!([{"kind":"point", "y": 1.0}]), // missing x
        );
        let err = adapter.segment(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn mask_format_unknown_rejected() {
        let backend = FixedBackend::new(vec![]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let mut req = SegmentRequest {
            input: image_rgb8(4, 4),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param(
            "mask-format",
            serde_json::Value::String("scribble".into()),
        );
        let err = adapter.segment(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn non_image_input_rejected() {
        let backend = FixedBackend::new(vec![]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let err = adapter
            .segment(SegmentRequest {
                input: Value::Text(Text {
                    content: "x".into(),
                    language: None,
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn backend_error_becomes_runtime() {
        struct Fail;
        impl SegmentBackend for Fail {
            fn run(
                &self,
                _image: BackendImage<'_>,
                _prompts: &[SegmentPrompt],
            ) -> core::result::Result<Vec<BackendSegment>, String> {
                Err("model crashed".into())
            }
        }
        let adapter = ComposedSegmentAdapter::new(Box::new(Fail));
        let err = adapter
            .segment(SegmentRequest {
                input: image_rgb8(4, 4),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Runtime(_)));
    }

    #[test]
    fn empty_bitmap_polygon_returns_degenerate_box() {
        // All-zeros bitmap → empty polygon at (0,0,0,0).
        let backend = FixedBackend::new(vec![bitmap_seg("a", 2, 2, vec![0, 0, 0, 0])]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
        let mut req = SegmentRequest {
            input: image_rgb8(2, 2),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param(
            "mask-format",
            serde_json::Value::String("polygon".into()),
        );
        let out = adapter.segment(req).unwrap();
        match &out.segments[0].mask {
            Mask::Polygon(rings) => {
                let ring = &rings[0];
                for &p in ring {
                    assert_eq!(p, (0.0, 0.0));
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let backend = FixedBackend::new(vec![]);
        let adapter = ComposedSegmentAdapter::new(Box::new(backend));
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
