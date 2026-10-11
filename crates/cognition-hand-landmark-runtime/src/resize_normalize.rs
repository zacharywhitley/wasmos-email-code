//! Resize + normalize.  Mirrors the
//! `tegmentum:cognition-vision@1.0.0/resize-normalize` WIT
//! interface.
//!
//! Nearest-neighbor resize to `target_width` × `target_height`
//! followed by mean/std normalization.  The output image
//! keeps the input's pixel format — the normalized f32 tensor
//! shape a model expects lives on the outgoing edge's
//! `TypeTag`, not encoded here.  A production consumer that
//! wants literal f32 tensors converts downstream.

use cognition_vision::{Image, PixelFormat};

/// Nearest-neighbor resize + mean/std normalization applied to
/// each channel.  Output is a same-format image with
/// dimensions `target_width` × `target_height`.  `mean` /
/// `std` are per-channel vectors — length must match the
/// format's channel count (3 for RGB8/BGR8, 4 for RGBA8, 1
/// for GRAY8/GRAY16).  Mismatched lengths pass through
/// without normalization.
///
/// Normalization formula per channel:
/// `out = clamp((in/255 - mean) / std * 255, 0, 255)`
///
/// Passthrough on:
/// - `target_width == 0` or `target_height == 0`
/// - Unknown pixel formats
pub fn run(
    input: Image,
    target_width: u32,
    target_height: u32,
    mean: &[f32],
    std: &[f32],
) -> Image {
    if target_width == 0 || target_height == 0 {
        return input;
    }
    let channels = channel_count(input.format);
    if channels == 0 {
        return input;
    }

    // Nearest-neighbor resize.
    let bytes_per_pixel = channels;
    let sw = input.width as usize;
    let sh = input.height as usize;
    let tw = target_width as usize;
    let th = target_height as usize;
    let mut resized = vec![0u8; tw * th * bytes_per_pixel];
    for ty in 0..th {
        let sy = (ty * sh) / th.max(1);
        for tx in 0..tw {
            let sx = (tx * sw) / tw.max(1);
            let src_off = (sy * sw + sx) * bytes_per_pixel;
            let dst_off = (ty * tw + tx) * bytes_per_pixel;
            if src_off + bytes_per_pixel <= input.data.len() {
                resized[dst_off..dst_off + bytes_per_pixel]
                    .copy_from_slice(&input.data[src_off..src_off + bytes_per_pixel]);
            }
        }
    }

    // Normalize (if mean+std lengths match channel count).
    if mean.len() == channels && std.len() == channels {
        for pixel in resized.chunks_exact_mut(bytes_per_pixel) {
            for (ch, byte) in pixel.iter_mut().enumerate() {
                let f = *byte as f32 / 255.0;
                let denom = std[ch].max(1e-8);
                let normalized = (f - mean[ch]) / denom;
                let out = (normalized * 255.0).clamp(0.0, 255.0);
                *byte = out as u8;
            }
        }
    }

    Image::new(target_width, target_height, input.format, resized).unwrap_or(input)
}

fn channel_count(format: PixelFormat) -> usize {
    match format {
        PixelFormat::Rgb8 | PixelFormat::Bgr8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => 1,
        PixelFormat::Gray16 => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_image(w: u32, h: u32, value: u8) -> Image {
        let data = vec![value; (w * h * 3) as usize];
        Image::new(w, h, PixelFormat::Rgb8, data).unwrap()
    }

    #[test]
    fn resize_to_same_dims_preserves_content() {
        let src = solid_image(4, 4, 128);
        let out = run(src, 4, 4, &[], &[]);
        assert_eq!(out.width, 4);
        assert_eq!(out.height, 4);
        assert!(out.data.iter().all(|&b| b == 128));
    }

    #[test]
    fn resize_smaller_dims_shrinks_image() {
        let src = solid_image(8, 8, 200);
        let out = run(src, 4, 4, &[], &[]);
        assert_eq!(out.width, 4);
        assert_eq!(out.height, 4);
        assert_eq!(out.data.len(), 4 * 4 * 3);
    }

    #[test]
    fn resize_larger_dims_upsamples_image() {
        let src = solid_image(2, 2, 50);
        let out = run(src, 4, 4, &[], &[]);
        assert_eq!(out.width, 4);
        assert_eq!(out.height, 4);
        // Nearest-neighbor upsampling preserves the source pixel value.
        assert!(out.data.iter().all(|&b| b == 50));
    }

    #[test]
    fn normalization_with_matching_mean_std_shifts_pixel_values() {
        let src = solid_image(2, 2, 128);
        // mean=[0.5, 0.5, 0.5], std=[0.5, 0.5, 0.5]:
        // (128/255 - 0.5) / 0.5 * 255 ≈ 3.5 → clamp to 3 or so.
        let out = run(src, 2, 2, &[0.5, 0.5, 0.5], &[0.5, 0.5, 0.5]);
        // Should NOT be 128 anymore — normalization applied.
        assert!(out.data.iter().any(|&b| b != 128));
    }

    #[test]
    fn zero_target_dims_passthrough() {
        let src = solid_image(4, 4, 128);
        let out = run(src.clone(), 0, 4, &[], &[]);
        assert_eq!(out.width, src.width);
        assert_eq!(out.height, src.height);
    }

    #[test]
    fn wrong_mean_length_skips_normalization() {
        let src = solid_image(2, 2, 128);
        // mean with length 4 for a 3-channel image → no normalization.
        let out = run(src, 2, 2, &[0.5, 0.5, 0.5, 0.5], &[0.5, 0.5, 0.5, 0.5]);
        assert!(out.data.iter().all(|&b| b == 128));
    }
}
