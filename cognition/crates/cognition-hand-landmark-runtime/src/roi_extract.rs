//! RoI extraction.  Mirrors the
//! `tegmentum:cognition-vision@1.0.0/roi-extract` WIT
//! interface.
//!
//! Crops a region-of-interest out of a source image using
//! the highest-scoring detection box, with optional padding.
//! This slice returns the crop of the FIRST detection only —
//! multi-instance batching is a follow-on when the pipeline
//! grows a batch-image edge type.

use cognition_vision::{DetectionList, Image, PixelFormat};

/// Extract the RoI crop of the first (typically the highest-
/// scored) detection.  `padding_ratio` expands the box outward
/// by that fraction on every side before cropping — hand-
/// landmark uses ~0.25 to give the model context.
///
/// The crop is clamped to the source image bounds.  When
/// `boxes` is empty the source image passes through
/// unchanged.  Non-RGB8 / RGBA8 / GRAY8 formats also pass
/// through unchanged (this slice supports byte-copy formats
/// only).
pub fn run(source: Image, boxes: DetectionList, padding_ratio: f32) -> Image {
    let Some(det) = boxes.detections.first() else {
        return source;
    };
    let bytes_per_pixel = bytes_per_pixel(source.format);
    if bytes_per_pixel == 0 {
        return source;
    }
    let padding = padding_ratio.max(0.0);
    let bbox = &det.bbox;
    let pad_w = bbox.width * padding;
    let pad_h = bbox.height * padding;
    let x0 = (bbox.x - pad_w).max(0.0) as u32;
    let y0 = (bbox.y - pad_h).max(0.0) as u32;
    let x1 = ((bbox.x + bbox.width + pad_w).min(source.width as f32)) as u32;
    let y1 = ((bbox.y + bbox.height + pad_h).min(source.height as f32)) as u32;
    let crop_w = x1.saturating_sub(x0);
    let crop_h = y1.saturating_sub(y0);
    if crop_w == 0 || crop_h == 0 {
        return source;
    }
    let stride = source.width as usize * bytes_per_pixel;
    let mut data = Vec::with_capacity((crop_w * crop_h) as usize * bytes_per_pixel);
    for row in y0..y1 {
        let start = row as usize * stride + x0 as usize * bytes_per_pixel;
        let end = start + crop_w as usize * bytes_per_pixel;
        if end > source.data.len() {
            break;
        }
        data.extend_from_slice(&source.data[start..end]);
    }
    Image::new(crop_w, crop_h, source.format, data).unwrap_or(source)
}

fn bytes_per_pixel(format: PixelFormat) -> usize {
    match format {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => 1,
        PixelFormat::Gray16 => 2,
        PixelFormat::Bgr8 => 3,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_vision::{BoundingBox, Detection};

    fn checker_image(w: u32, h: u32) -> Image {
        // Simple RGB8 image with data[i] = i (mod 256) so we
        // can eyeball offsets in the crop.
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for i in 0..(w * h * 3) {
            data.push((i % 256) as u8);
        }
        Image::new(w, h, PixelFormat::Rgb8, data).unwrap()
    }

    fn det(x: f32, y: f32, w: f32, h: f32) -> Detection {
        Detection {
            bbox: BoundingBox {
                x,
                y,
                width: w,
                height: h,
                confidence: 0.9,
            },
            class_id: 0,
            label: String::new(),
            score: 0.9,
        }
    }

    #[test]
    fn empty_detections_passes_image_through() {
        let src = checker_image(4, 4);
        let out = run(src.clone(), DetectionList { detections: vec![] }, 0.0);
        assert_eq!(out.width, src.width);
        assert_eq!(out.height, src.height);
    }

    #[test]
    fn zero_padding_crop_matches_bbox() {
        let src = checker_image(10, 10);
        let out = run(
            src,
            DetectionList {
                detections: vec![det(2.0, 2.0, 4.0, 4.0)],
            },
            0.0,
        );
        assert_eq!(out.width, 4);
        assert_eq!(out.height, 4);
        assert_eq!(out.data.len(), 4 * 4 * 3);
    }

    #[test]
    fn padding_expands_crop_bounds_clamped_to_image() {
        let src = checker_image(10, 10);
        let out = run(
            src,
            DetectionList {
                detections: vec![det(2.0, 2.0, 4.0, 4.0)],
            },
            0.5, // 50% padding on each side → +2 per side.
        );
        // 4x4 bbox at (2,2) with 50% padding = 2px per side →
        // [0..8, 0..8], clamped inside 10x10 → 8x8 crop.
        assert_eq!(out.width, 8);
        assert_eq!(out.height, 8);
    }

    #[test]
    fn crop_off_image_clamps_to_bounds() {
        let src = checker_image(10, 10);
        let out = run(
            src,
            DetectionList {
                detections: vec![det(-5.0, -5.0, 4.0, 4.0)],
            },
            0.0,
        );
        // Bbox [-5..-1, -5..-1] clamps to [0..0, 0..0] = empty.
        // Falls back to passthrough (empty crop → return source).
        assert_eq!(out.width, 10);
    }
}
