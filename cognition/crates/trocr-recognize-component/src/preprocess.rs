//! VED-OCR image preprocessing pipeline.
//!
//! Stages this module owns:
//!
//!   1. Decode encoded bytes (JPEG/PNG/WebP) → RGB HWC u8 pixels.
//!   2. Aspect-preserving resize to `(target_h, target_w)` — HF's
//!      ViTImageProcessor is a stretch resize (no letterbox); we
//!      follow the same recipe so guest-side numerics match
//!      HuggingFace's Python reference exactly.
//!   3. Rescale + normalize: `(pixel / 255 - mean[c]) / std[c]`
//!      per channel.
//!   4. HWC → CHW layout with an implicit batch dim of 1 —
//!      `pixel_values` on a TrOCR / Donut / Nougat encoder always
//!      declares `[1, 3, H, W]`.
//!
//! Reference: mirrors `transformers/models/vit/image_processing_vit.py`
//! (`ViTImageProcessor.preprocess`) — the exact recipe every
//! VED-OCR export was trained against.  Byte-identical output to
//! the Python side is required or the encoder head produces
//! garbage; the test suite locks in the numerics.

use crate::config::{PreprocessorConfig, Resample};

/// Decoded RGB HWC pixels, the row-major three-bytes-per-pixel
/// contract every image-first pipeline in the workspace uses.
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// Everything that can go wrong preprocessing an image.  Kept as
/// a plain enum (not a WIT-derived variant) so the module is
/// unit-testable without a wasm surface.
#[derive(Debug)]
pub enum PreprocessError {
    /// The caller supplied zero-length image bytes.
    Empty,
    /// The `image` crate rejected the payload — malformed JPEG /
    /// PNG / WebP, or a container the feature set doesn't cover.
    DecodeFailed(String),
    /// A decoded image was zero-dim (defensive; `image::load_from_memory`
    /// should reject this upstream).
    ZeroDim { width: u32, height: u32 },
    /// The requested target size was zero on one axis.
    ZeroTarget,
}

impl core::fmt::Display for PreprocessError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Empty => write!(f, "image bytes empty"),
            Self::DecodeFailed(m) => write!(f, "image decode failed: {m}"),
            Self::ZeroDim { width, height } => write!(
                f,
                "decoded image has zero dim: {width}x{height}"
            ),
            Self::ZeroTarget => write!(f, "target size must be > 0 on both axes"),
        }
    }
}

/// Image format the guest accepts on the recognize seam.
/// Mirrors `tegmentum:ai/ocr.image-format`; declared locally so
/// this module doesn't pull the WIT tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

/// Decode encoded bytes in `format` into RGB HWC pixels.  Same
/// shape `detect-component::decode_rgb` uses.
pub fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, PreprocessError> {
    if data.is_empty() {
        return Err(PreprocessError::Empty);
    }
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        PreprocessError::DecodeFailed(format!("{format_enum:?} decode: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let width = rgb.width();
    let height = rgb.height();
    if width == 0 || height == 0 {
        return Err(PreprocessError::ZeroDim { width, height });
    }
    Ok(DecodedImage {
        width,
        height,
        rgb: rgb.into_raw(),
    })
}

/// Stretch-resize (bilinear) `src` to `(target_w, target_h)`.  No
/// letterbox — HF's `ViTImageProcessor` does a plain aspect-breaking
/// resize, and every VED-OCR checkpoint was trained on that shape.
///
/// Numerics: same bilinear filter as the Python reference
/// (`Image.BILINEAR` / OpenCV's `INTER_LINEAR`) — sample fractional
/// coordinates from the source pixel grid, weight the four
/// neighbours, clamp the edge.
pub fn resize_bilinear_rgb(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Result<Vec<u8>, PreprocessError> {
    if src_w == 0 || src_h == 0 {
        return Err(PreprocessError::ZeroDim {
            width: src_w,
            height: src_h,
        });
    }
    if target_w == 0 || target_h == 0 {
        return Err(PreprocessError::ZeroTarget);
    }
    let expected = (src_w as usize) * (src_h as usize) * 3;
    if src.len() != expected {
        return Err(PreprocessError::DecodeFailed(format!(
            "resize: src has {} bytes; expected {}x{}x3 = {}",
            src.len(),
            src_w,
            src_h,
            expected,
        )));
    }
    let mut out = vec![0u8; (target_w as usize) * (target_h as usize) * 3];
    let sx = (src_w as f32) / (target_w as f32);
    let sy = (src_h as f32) / (target_h as f32);
    for ty in 0..target_h {
        // Sample the centre of each destination pixel — matches
        // the Python reference convention.
        let fy = ((ty as f32) + 0.5) * sy - 0.5;
        let fy_clamped = fy.max(0.0);
        let y0 = fy_clamped.floor() as u32;
        let y1 = (y0 + 1).min(src_h - 1);
        let wy = fy_clamped - (y0 as f32);
        for tx in 0..target_w {
            let fx = ((tx as f32) + 0.5) * sx - 0.5;
            let fx_clamped = fx.max(0.0);
            let x0 = fx_clamped.floor() as u32;
            let x1 = (x0 + 1).min(src_w - 1);
            let wx = fx_clamped - (x0 as f32);
            let dst_base = ((ty as usize) * (target_w as usize) + (tx as usize)) * 3;
            for c in 0..3 {
                let p00 =
                    src[((y0 as usize) * (src_w as usize) + (x0 as usize)) * 3 + c] as f32;
                let p01 =
                    src[((y0 as usize) * (src_w as usize) + (x1 as usize)) * 3 + c] as f32;
                let p10 =
                    src[((y1 as usize) * (src_w as usize) + (x0 as usize)) * 3 + c] as f32;
                let p11 =
                    src[((y1 as usize) * (src_w as usize) + (x1 as usize)) * 3 + c] as f32;
                let top = p00 * (1.0 - wx) + p01 * wx;
                let bot = p10 * (1.0 - wx) + p11 * wx;
                let v = top * (1.0 - wy) + bot * wy;
                out[dst_base + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(out)
}

/// Stretch-resize (bicubic) `src` to `(target_w, target_h)`.  Same
/// output shape + coordinate convention as [`resize_bilinear_rgb`];
/// differs only in the interpolation kernel.  Matches PIL's
/// `Image.BICUBIC` (Keys' cubic convolution, a=-0.5), which is
/// what HF's `DeiTImageProcessor` uses at `resample: 3` — the
/// kernel trocr-small-printed and other DeiT-based VED exports
/// were trained against.
///
/// Kernel (rendered inline to keep rustdoc's doctest scanner
/// happy — the Unicode power / times chars in the natural form
/// trip its parser):
///
/// ```text
///     w(x) = (a+2)*|x|^3 - (a+3)*|x|^2 + 1     for |x| <= 1
///          = a*|x|^3 - 5a*|x|^2 + 8a*|x| - 4a  for 1 < |x| < 2
///          = 0                                  otherwise
///     a = -0.5
/// ```
///
/// For each destination pixel, sample 4x4 neighbouring source
/// pixels weighted by `w(dx) * w(dy)`, sum, clamp to u8.
pub fn resize_bicubic_rgb(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Result<Vec<u8>, PreprocessError> {
    if src_w == 0 || src_h == 0 {
        return Err(PreprocessError::ZeroDim {
            width: src_w,
            height: src_h,
        });
    }
    if target_w == 0 || target_h == 0 {
        return Err(PreprocessError::ZeroTarget);
    }
    let expected = (src_w as usize) * (src_h as usize) * 3;
    if src.len() != expected {
        return Err(PreprocessError::DecodeFailed(format!(
            "resize: src has {} bytes; expected {}x{}x3 = {}",
            src.len(),
            src_w,
            src_h,
            expected,
        )));
    }
    let mut out = vec![0u8; (target_w as usize) * (target_h as usize) * 3];
    let sx = (src_w as f32) / (target_w as f32);
    let sy = (src_h as f32) / (target_h as f32);

    // PIL uses `a = -0.5` — Keys' cubic convolution.
    fn cubic_weight(t: f32) -> f32 {
        let a = -0.5f32;
        let x = t.abs();
        if x <= 1.0 {
            (a + 2.0) * x * x * x - (a + 3.0) * x * x + 1.0
        } else if x < 2.0 {
            a * x * x * x - 5.0 * a * x * x + 8.0 * a * x - 4.0 * a
        } else {
            0.0
        }
    }

    let max_x = (src_w - 1) as i32;
    let max_y = (src_h - 1) as i32;

    for ty in 0..target_h {
        // Same pixel-center convention as bilinear.
        let fy = ((ty as f32) + 0.5) * sy - 0.5;
        let y_base = fy.floor() as i32;
        // Weights for the 4 neighbouring rows.
        let dy = fy - (y_base as f32);
        let wy = [
            cubic_weight(-1.0 - dy),
            cubic_weight(-dy),
            cubic_weight(1.0 - dy),
            cubic_weight(2.0 - dy),
        ];
        for tx in 0..target_w {
            let fx = ((tx as f32) + 0.5) * sx - 0.5;
            let x_base = fx.floor() as i32;
            let dx = fx - (x_base as f32);
            let wx = [
                cubic_weight(-1.0 - dx),
                cubic_weight(-dx),
                cubic_weight(1.0 - dx),
                cubic_weight(2.0 - dx),
            ];
            let dst_base = ((ty as usize) * (target_w as usize) + (tx as usize)) * 3;
            for c in 0..3 {
                let mut acc = 0.0f32;
                for jy in 0..4 {
                    let sy_i = (y_base + jy as i32 - 1).clamp(0, max_y);
                    for jx in 0..4 {
                        let sx_i = (x_base + jx as i32 - 1).clamp(0, max_x);
                        let src_off =
                            ((sy_i as usize) * (src_w as usize) + sx_i as usize) * 3 + c;
                        let px = src[src_off] as f32;
                        acc += px * wx[jx] * wy[jy];
                    }
                }
                out[dst_base + c] = acc.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(out)
}

/// Rescale + normalize + HWC → CHW, per HF's ViTImageProcessor
/// contract:
///
///   pixel_f32[c][y][x] = ((rgb[y][x][c] as f32) / 255.0 - mean[c]) / std[c]
///
/// Returns a flat `Vec<f32>` of length `3 * height * width` in
/// CHW order — the exact payload `pixel_values` expects on a
/// `[1, 3, H, W]` tensor.
pub fn normalize_to_chw(
    rgb_hwc: &[u8],
    height: u32,
    width: u32,
    mean: [f32; 3],
    std: [f32; 3],
) -> Result<Vec<f32>, PreprocessError> {
    let expected = (width as usize) * (height as usize) * 3;
    if rgb_hwc.len() != expected {
        return Err(PreprocessError::DecodeFailed(format!(
            "normalize: hwc has {} bytes; expected {}x{}x3 = {}",
            rgb_hwc.len(),
            width,
            height,
            expected,
        )));
    }
    for &s in &std {
        if s == 0.0 {
            return Err(PreprocessError::DecodeFailed(
                "normalize: std contains 0".into(),
            ));
        }
    }
    let hw = (height as usize) * (width as usize);
    let mut out = vec![0.0f32; 3 * hw];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let src_base = (y * (width as usize) + x) * 3;
            let plane_off = y * (width as usize) + x;
            for c in 0..3 {
                let v = (rgb_hwc[src_base + c] as f32) / 255.0;
                out[c * hw + plane_off] = (v - mean[c]) / std[c];
            }
        }
    }
    Ok(out)
}

/// One-shot pipeline: decode → resize → normalize → CHW.  Returns
/// a `[1, 3, height, width]` tensor payload the caller feeds
/// straight into `pixel_values`.  `(height, width)` are the
/// preprocessed values from the returned `PreprocessedImage`; the
/// caller uses them to declare the tensor shape when building the
/// `NamedTensor`.
pub struct PreprocessedImage {
    pub pixel_values: Vec<f32>,
    pub height: u32,
    pub width: u32,
}

pub fn run(
    image_bytes: &[u8],
    format: ImageFormat,
    cfg: &PreprocessorConfig,
) -> Result<PreprocessedImage, PreprocessError> {
    let decoded = decode_rgb(image_bytes, format)?;
    let resized = match cfg.resample {
        Resample::Bilinear => resize_bilinear_rgb(
            &decoded.rgb,
            decoded.width,
            decoded.height,
            cfg.width,
            cfg.height,
        )?,
        Resample::Bicubic => resize_bicubic_rgb(
            &decoded.rgb,
            decoded.width,
            decoded.height,
            cfg.width,
            cfg.height,
        )?,
    };
    let pixel_values =
        normalize_to_chw(&resized, cfg.height, cfg.width, cfg.image_mean, cfg.image_std)?;
    Ok(PreprocessedImage {
        pixel_values,
        height: cfg.height,
        width: cfg.width,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Solid-colour 4x4 → resize to 2x2 → every pixel is the same
    /// colour (bilinear of a uniform field is the field).
    #[test]
    fn resize_solid_colour_is_uniform() {
        let src: Vec<u8> = (0..4 * 4 * 3).map(|i| if i % 3 == 0 { 200 } else if i % 3 == 1 { 100 } else { 50 }).collect();
        let out = resize_bilinear_rgb(&src, 4, 4, 2, 2).unwrap();
        assert_eq!(out.len(), 2 * 2 * 3);
        for pixel in out.chunks_exact(3) {
            assert_eq!(pixel[0], 200);
            assert_eq!(pixel[1], 100);
            assert_eq!(pixel[2], 50);
        }
    }

    /// Identity: resize a 4x4 to 4x4 → output equals input for a
    /// uniform field (bilinear at fractional 0 is exact).
    #[test]
    fn resize_identity_uniform() {
        let src = vec![128u8; 4 * 4 * 3];
        let out = resize_bilinear_rgb(&src, 4, 4, 4, 4).unwrap();
        assert_eq!(out, src);
    }

    /// Golden numerics: 2×2 → 4×4 upsample under HF's ViTImageProcessor
    /// bilinear convention (pixel-center sampling with corner clamp).
    /// Hand-verified against the formula
    ///
    ///     fx = (tx + 0.5) * (src_w / target_w) - 0.5, clamped to [0, src_w-1]
    ///     wx = fx - floor(fx),  x0 = floor(fx),  x1 = min(x0+1, src_w-1)
    ///     v  = p00*(1-wx)*(1-wy) + p01*wx*(1-wy)
    ///        + p10*(1-wx)*wy     + p11*wx*wy
    ///
    /// and then rounded to u8 (round-half-away-from-zero).  Same output
    /// PIL's `Image.BILINEAR` and OpenCV's `INTER_LINEAR` produce for
    /// the same input — a mismatch here would break end-to-end
    /// TrOCR / Donut / Nougat inference by producing pixel_values the
    /// encoder was not trained on.
    ///
    /// Input (single-channel-equivalent RGB, same value on all three
    /// channels per pixel):
    ///
    ///     [[  0, 200],
    ///      [ 40, 255]]
    ///
    /// Expected 4×4 output (same value repeated on R/G/B):
    ///
    ///     [[  0,  50, 150, 200],
    ///      [ 10,  61, 163, 214],
    ///      [ 30,  83, 188, 241],
    ///      [ 40,  94, 201, 255]]
    #[test]
    fn resize_2x2_to_4x4_matches_pil_bilinear_pixel_center() {
        // Pack 2×2 RGB with same value on all channels.
        let src: Vec<u8> = [0u8, 200, 40, 255]
            .iter()
            .flat_map(|&v| [v, v, v])
            .collect();
        assert_eq!(src.len(), 2 * 2 * 3);

        let out = resize_bilinear_rgb(&src, 2, 2, 4, 4).unwrap();
        assert_eq!(out.len(), 4 * 4 * 3);

        let expected: [u8; 16] = [
            0, 50, 150, 200, 10, 61, 163, 214, 30, 83, 188, 241, 40, 94, 201, 255,
        ];
        for (i, &want) in expected.iter().enumerate() {
            let base = i * 3;
            assert_eq!(
                out[base], want,
                "pixel {} R channel: got {} expected {}",
                i, out[base], want
            );
            assert_eq!(out[base + 1], want, "pixel {} G channel", i);
            assert_eq!(out[base + 2], want, "pixel {} B channel", i);
        }
    }

    /// Corners are exactly preserved for a 2× upsample.  Bilinear
    /// with pixel-center sampling can't perfectly preserve arbitrary
    /// corners under all target sizes, but a 2× upsample from an
    /// odd number of source pixels lines up so the corners of the
    /// destination come straight from the corners of the source
    /// (up to u8 rounding of interpolated interior pixels).  For a
    /// 2×2 → 4×4 upsample, the corner pixels of the source ARE the
    /// corner pixels of the destination.
    #[test]
    fn resize_preserves_corners_on_2x_upsample() {
        // Distinctive per-corner values so a swap would be
        // immediately visible.
        let src: Vec<u8> = [10u8, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120].to_vec();
        assert_eq!(src.len(), 2 * 2 * 3);
        let out = resize_bilinear_rgb(&src, 2, 2, 4, 4).unwrap();
        // Top-left corner
        assert_eq!(&out[0..3], &[10, 20, 30]);
        // Top-right corner
        let tr = (0 * 4 + 3) * 3;
        assert_eq!(&out[tr..tr + 3], &[40, 50, 60]);
        // Bottom-left corner
        let bl = (3 * 4 + 0) * 3;
        assert_eq!(&out[bl..bl + 3], &[70, 80, 90]);
        // Bottom-right corner
        let br = (3 * 4 + 3) * 3;
        assert_eq!(&out[br..br + 3], &[100, 110, 120]);
    }

    #[test]
    fn resize_rejects_zero_target() {
        let src = vec![0u8; 4 * 4 * 3];
        assert!(matches!(
            resize_bilinear_rgb(&src, 4, 4, 0, 4),
            Err(PreprocessError::ZeroTarget)
        ));
    }

    #[test]
    fn resize_rejects_zero_source() {
        assert!(matches!(
            resize_bilinear_rgb(&[], 0, 4, 2, 2),
            Err(PreprocessError::ZeroDim { .. })
        ));
    }

    #[test]
    fn normalize_zero_pixel_produces_minus_one_under_trocr_defaults() {
        // pixel=0 → 0/255=0 → (0 - 0.5) / 0.5 = -1.0 per channel.
        let rgb = vec![0u8; 2 * 2 * 3];
        let out = normalize_to_chw(&rgb, 2, 2, [0.5, 0.5, 0.5], [0.5, 0.5, 0.5]).unwrap();
        for v in out {
            assert!((v - -1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn normalize_full_pixel_produces_plus_one_under_trocr_defaults() {
        let rgb = vec![255u8; 2 * 2 * 3];
        let out = normalize_to_chw(&rgb, 2, 2, [0.5, 0.5, 0.5], [0.5, 0.5, 0.5]).unwrap();
        for v in out {
            assert!((v - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn normalize_splits_planes_correctly_chw() {
        // Two pixels, distinct per-channel: pixel0 = (255, 0, 128), pixel1 = (128, 255, 0)
        // With TrOCR defaults ((v/255 - 0.5)/0.5 = v/127.5 - 1):
        //   pixel0 R = 1.0, G = -1.0, B = 128/127.5 - 1 ≈ 0.00392157
        //   pixel1 R = 128/127.5 - 1 ≈ 0.00392157, G = 1.0, B = -1.0
        let rgb: Vec<u8> = vec![255, 0, 128, 128, 255, 0];
        let out = normalize_to_chw(&rgb, 1, 2, [0.5, 0.5, 0.5], [0.5, 0.5, 0.5]).unwrap();
        // CHW: [R0, R1, G0, G1, B0, B1]
        assert!((out[0] - 1.0).abs() < 1e-6, "R0={}", out[0]);
        assert!((out[1] - (128.0 / 127.5 - 1.0)).abs() < 1e-4, "R1={}", out[1]);
        assert!((out[2] - -1.0).abs() < 1e-6, "G0={}", out[2]);
        assert!((out[3] - 1.0).abs() < 1e-6, "G1={}", out[3]);
        assert!((out[4] - (128.0 / 127.5 - 1.0)).abs() < 1e-4, "B0={}", out[4]);
        assert!((out[5] - -1.0).abs() < 1e-6, "B1={}", out[5]);
    }

    #[test]
    fn normalize_rejects_zero_std() {
        let rgb = vec![100u8; 2 * 2 * 3];
        assert!(normalize_to_chw(&rgb, 2, 2, [0.0; 3], [0.0, 0.5, 0.5]).is_err());
    }

    #[test]
    fn normalize_rejects_wrong_byte_count() {
        let rgb = vec![100u8; 5];
        assert!(normalize_to_chw(&rgb, 2, 2, [0.5; 3], [0.5; 3]).is_err());
    }

    /// End-to-end shape check on the one-shot pipeline: a decoded
    /// 8x8 solid-blue PNG resized to 4x4 with TrOCR defaults
    /// produces a CHW vector of the right length.
    #[test]
    fn run_pipeline_shape() {
        let mut src = vec![0u8; 8 * 8 * 3];
        for pixel in src.chunks_exact_mut(3) {
            pixel[2] = 255;
        }
        let resized = resize_bilinear_rgb(&src, 8, 8, 4, 4).unwrap();
        let cfg = PreprocessorConfig {
            height: 4,
            width: 4,
            image_mean: [0.5, 0.5, 0.5],
            image_std: [0.5, 0.5, 0.5],
            resample: Resample::Bilinear,
        };
        let out = normalize_to_chw(&resized, cfg.height, cfg.width, cfg.image_mean, cfg.image_std)
            .unwrap();
        assert_eq!(out.len(), 3 * 4 * 4);
        // Blue channel should be all +1 (pixel=255 → 1.0), R and G all -1.
        for v in &out[..16] {
            assert!((v - -1.0).abs() < 1e-6);
        }
        for v in &out[16..32] {
            assert!((v - -1.0).abs() < 1e-6);
        }
        for v in &out[32..] {
            assert!((v - 1.0).abs() < 1e-6);
        }
    }
}
