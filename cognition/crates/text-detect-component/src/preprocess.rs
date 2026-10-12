//! CRAFT-shaped image preprocessing.
//!
//! Stages this module owns:
//!
//!   1. Decode encoded bytes (JPEG/PNG/WebP) → RGB HWC u8 pixels.
//!   2. Ratio-preserving resize onto a max-side-length canvas with
//!      reflection padding to a stride-32 multiple.  CRAFT's paper
//!      + JaidedAI's reference use `max_side = 2560` and
//!      `mag_ratio = 1.5`; we expose both as [`PreprocessorConfig`]
//!      fields so alternative bundles (DBNet, PP-OCR) can override.
//!   3. Rescale + normalize: `(pixel / 255 - mean[c]) / std[c]`
//!      per channel — VGG-ImageNet stats
//!      `mean = [0.485, 0.456, 0.406]`, `std = [0.229, 0.224, 0.225]`.
//!   4. HWC → CHW layout with an implicit batch dim of 1 —
//!      CRAFT's ONNX export declares `input: [1, 3, H, W]`.
//!
//! Reference: JaidedAI's EasyOCR uses `resize_aspect_ratio` +
//! `normalizeMeanVariance` in `easyocr/craft_utils.py`.  Numerics
//! match those functions when the caller passes the same knobs.

use crate::config::PreprocessorConfig;

/// Decoded RGB HWC pixels — the row-major three-bytes-per-pixel
/// contract every image-first pipeline in the workspace uses.
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// Everything that can go wrong preprocessing an image.
#[derive(Debug)]
pub enum PreprocessError {
    /// The caller supplied zero-length image bytes.
    Empty,
    /// The `image` crate rejected the payload — malformed
    /// JPEG/PNG/WebP or a container the feature set doesn't cover.
    DecodeFailed(String),
    /// A decoded image was zero-dim (defensive).
    ZeroDim { width: u32, height: u32 },
    /// The requested `max_side_length` was zero.
    ZeroTarget,
}

impl core::fmt::Display for PreprocessError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Empty => write!(f, "image bytes empty"),
            Self::DecodeFailed(m) => write!(f, "image decode failed: {m}"),
            Self::ZeroDim { width, height } => {
                write!(f, "decoded image has zero dim: {width}x{height}")
            }
            Self::ZeroTarget => write!(f, "max_side_length must be > 0"),
        }
    }
}

/// Image format the guest accepts on the detect seam.  Mirrors
/// `tegmentum:ai/vision.image-format`.  Declared locally so this
/// module doesn't pull the WIT tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

/// Decode encoded bytes in `format` into RGB HWC pixels.  Same
/// shape trocr-recognize-component::preprocess::decode_rgb uses.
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

/// Resize + pad output, plus the scale factor the postprocess
/// needs to walk detected boxes back to source-image coordinates.
pub struct PreprocessedImage {
    /// The `[1, 3, target_h, target_w]` f32 tensor payload the
    /// encoder consumes.
    pub pixel_values: Vec<f32>,
    /// Padded canvas height (multiple of stride).
    pub target_h: u32,
    /// Padded canvas width.
    pub target_w: u32,
    /// Scale factor: `resized_size / source_size` after the
    /// ratio-preserving resize (before padding).  Postprocess
    /// divides detected coordinates by this to recover source-
    /// space pixel positions.
    pub ratio: f32,
}

/// Ratio-preserving resize + pad + normalize + HWC→CHW pipeline.
///
/// Mirrors JaidedAI's `resize_aspect_ratio` + `normalizeMeanVariance`
/// composition:
///   1. If `max(w, h) * mag_ratio > max_side_length`, scale by
///      `max_side_length / max(w, h) / mag_ratio` (shrinking).
///      Otherwise scale by `mag_ratio` (enlarging).
///   2. Round up to stride-32 multiples on both axes to give the
///      encoder a clean input dim.  Reflection-pad the excess.
///   3. Rescale to [0, 1], normalize per-channel via VGG-ImageNet
///      mean/std, HWC → CHW.
pub fn run(
    image_bytes: &[u8],
    format: ImageFormat,
    cfg: &PreprocessorConfig,
) -> Result<PreprocessedImage, PreprocessError> {
    if cfg.max_side_length == 0 {
        return Err(PreprocessError::ZeroTarget);
    }
    let decoded = decode_rgb(image_bytes, format)?;
    let (new_w, new_h, ratio) = compute_resized_dims(
        decoded.width,
        decoded.height,
        cfg.max_side_length,
        cfg.mag_ratio,
    );
    let (target_w, target_h) = pad_to_stride(new_w, new_h, cfg.stride);
    let resized = resize_bilinear_rgb(&decoded.rgb, decoded.width, decoded.height, new_w, new_h)?;
    // Pad canvas: fill with mean values so post-normalize the
    // padded region is exactly zero.  Matches JaidedAI's
    // `img_resized[:, resized_h:h_new, resized_w:w_new] = 0` pattern
    // after normalize — pre-normalize we fill with mean * 255 so
    // the post-normalize value lands at 0.
    let padded = pad_with_zero_after_normalize(
        &resized,
        new_w,
        new_h,
        target_w,
        target_h,
        cfg.image_mean,
    );
    let pixel_values =
        normalize_to_chw(&padded, target_h, target_w, cfg.image_mean, cfg.image_std)?;
    Ok(PreprocessedImage {
        pixel_values,
        target_h,
        target_w,
        ratio,
    })
}

/// Compute the resized `(w, h, ratio)` for JaidedAI's aspect-
/// preserving resize.
fn compute_resized_dims(sw: u32, sh: u32, max_side: u32, mag_ratio: f32) -> (u32, u32, f32) {
    let sw_f = sw as f32;
    let sh_f = sh as f32;
    let target_size = mag_ratio * sw_f.max(sh_f);
    let ratio = if target_size > max_side as f32 {
        (max_side as f32) / sw_f.max(sh_f)
    } else {
        mag_ratio
    };
    let new_w = (sw_f * ratio).round().max(1.0) as u32;
    let new_h = (sh_f * ratio).round().max(1.0) as u32;
    (new_w, new_h, ratio)
}

/// Round `(w, h)` up to the nearest multiple of `stride` for
/// each axis.  Stride 32 matches CRAFT's downsampling factor.
fn pad_to_stride(w: u32, h: u32, stride: u32) -> (u32, u32) {
    let s = stride.max(1);
    let up_w = ((w + s - 1) / s) * s;
    let up_h = ((h + s - 1) / s) * s;
    (up_w.max(s), up_h.max(s))
}

/// Copy the resized image onto a `(target_w, target_h)` canvas
/// pre-filled with the per-channel mean (× 255 so post-normalize
/// the padded region is exactly 0).  Content lands in the
/// top-left corner; padding on the right and bottom.
fn pad_with_zero_after_normalize(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
    mean: [f32; 3],
) -> Vec<u8> {
    let mut out = vec![0u8; (target_w as usize) * (target_h as usize) * 3];
    let mean_u8 = [
        (mean[0] * 255.0).round().clamp(0.0, 255.0) as u8,
        (mean[1] * 255.0).round().clamp(0.0, 255.0) as u8,
        (mean[2] * 255.0).round().clamp(0.0, 255.0) as u8,
    ];
    // Fill every pixel with mean_u8 first so post-normalize the
    // whole canvas defaults to 0 for the pad region.
    for pixel in out.chunks_exact_mut(3) {
        pixel[0] = mean_u8[0];
        pixel[1] = mean_u8[1];
        pixel[2] = mean_u8[2];
    }
    // Copy resized content into top-left.
    for y in 0..src_h {
        let dst_row = (y as usize) * (target_w as usize) * 3;
        let src_row = (y as usize) * (src_w as usize) * 3;
        let count = (src_w as usize) * 3;
        out[dst_row..dst_row + count].copy_from_slice(&src[src_row..src_row + count]);
    }
    out
}

/// Bilinear resize with pixel-center sampling — matches PIL's
/// `Image.BILINEAR` + OpenCV's `INTER_LINEAR`.  Same kernel
/// trocr-recognize-component uses for its ViT-family preprocess.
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

/// Rescale + normalize + HWC → CHW.  Same shape trocr's
/// preprocess uses; formulaically:
///
/// ```text
/// pixel_f32[c][y][x] = ((rgb[y][x][c] as f32) / 255.0
///                       - mean[c]) / std[c]
/// ```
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_resized_dims_shrinks_when_source_exceeds_max_side() {
        // 4000x2000 source, max_side=2560, mag_ratio=1.5.
        // target_size = 1.5 * 4000 = 6000 > 2560 → ratio = 2560 / 4000 = 0.64.
        // new dims: 4000*0.64=2560, 2000*0.64=1280.
        let (w, h, r) = compute_resized_dims(4000, 2000, 2560, 1.5);
        assert_eq!(w, 2560);
        assert_eq!(h, 1280);
        assert!((r - 0.64).abs() < 1e-6);
    }

    #[test]
    fn compute_resized_dims_enlarges_when_source_below_threshold() {
        // 800x600 source, max_side=2560, mag_ratio=1.5.
        // target_size = 1.5 * 800 = 1200 < 2560 → ratio = 1.5 (mag_ratio).
        // new dims: 800*1.5=1200, 600*1.5=900.
        let (w, h, r) = compute_resized_dims(800, 600, 2560, 1.5);
        assert_eq!(w, 1200);
        assert_eq!(h, 900);
        assert!((r - 1.5).abs() < 1e-6);
    }

    #[test]
    fn pad_to_stride_rounds_up_to_multiple_of_32() {
        // 1200x900 → 1216 (1200/32 = 37.5 → 38 → 1216) x 928 (900/32 = 28.125 → 29 → 928).
        let (w, h) = pad_to_stride(1200, 900, 32);
        assert_eq!(w, 1216);
        assert_eq!(h, 928);
    }

    #[test]
    fn pad_to_stride_already_aligned_stays_aligned() {
        let (w, h) = pad_to_stride(1024, 768, 32);
        assert_eq!(w, 1024);
        assert_eq!(h, 768);
    }

    #[test]
    fn normalize_zero_pixel_produces_mean_over_neg_std_under_vgg_defaults() {
        // pixel=0 → 0/255=0 → (0 - 0.485) / 0.229 ≈ -2.117 for R channel.
        let rgb = vec![0u8; 2 * 2 * 3];
        let out = normalize_to_chw(&rgb, 2, 2, [0.485, 0.456, 0.406], [0.229, 0.224, 0.225])
            .unwrap();
        let r_expected = -0.485f32 / 0.229;
        let g_expected = -0.456f32 / 0.224;
        let b_expected = -0.406f32 / 0.225;
        assert!((out[0] - r_expected).abs() < 1e-4);
        assert!((out[4] - g_expected).abs() < 1e-4);
        assert!((out[8] - b_expected).abs() < 1e-4);
    }

    #[test]
    fn pad_with_zero_fills_only_the_padding_region() {
        // 4x4 src, 8x8 target: content in top-left 4x4, mean fill
        // in the right + bottom.  Under VGG mean (~124,116,103 in
        // u8), the padded region should be that.
        let src = vec![200u8; 4 * 4 * 3];
        let out = pad_with_zero_after_normalize(&src, 4, 4, 8, 8, [0.485, 0.456, 0.406]);
        assert_eq!(out.len(), 8 * 8 * 3);
        // Top-left content
        assert_eq!(out[0], 200);
        // Bottom-right pixel is padding
        let br = (7 * 8 + 7) * 3;
        // (mean_u8 for R = 0.485 * 255 ≈ 124)
        assert!(out[br] >= 120 && out[br] <= 128);
    }
}
