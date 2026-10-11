//! Image preprocessing for the YOLOv8n input pipeline.
//!
//! Stages 3–5 of the M10 pipeline decomposition (docs/milestone-10-plan.md
//! §3): letterbox (aspect-preserving resize + grey pad) → normalise
//! (u8 → f32/255) → to_tensor (HWC → CHW, add batch dim). The letterbox
//! parameters (scale + pad_x + pad_y) travel forward as `LetterboxInfo`
//! so `postprocess::coord_transform` can undo them.
//!
//! Reference: mirrors the standard Ultralytics preprocessing recipe
//! (`ultralytics/data/augment.py::LetterBox`) — resize by
//! `min(target/w, target/h)`, pad the remainder to `target × target`
//! with grey (114, 114, 114), and pre-divide by 255. Grey padding is
//! Ultralytics' default (`fill_value=114`); the model is trained on
//! this specific value, so changing it degrades accuracy.

/// Everything the postprocess stage needs to walk box coordinates back
/// to the caller's original image pixel space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LetterboxInfo {
    /// Original image dimensions in pixels.
    pub source_width: u32,
    pub source_height: u32,
    /// Target square after letterbox — `DEFAULT_TARGET_SIZE` (640)
    /// for YOLOv8n's reference export, but a runtime-discoverable
    /// value now (see `letterbox`'s `target_size` param).
    pub target_size: u32,
    /// Scale factor applied to the source so the longer side fits inside
    /// `target_size`. `scaled_source_dim = round(source_dim * scale)`.
    pub scale: f32,
    /// Padding placed on the left / top of the scaled image to centre it
    /// inside the target square.
    pub pad_x: u32,
    pub pad_y: u32,
}

/// YOLOv8n's reference input side length — the export declares
/// `[1, 3, 640, 640]` on the `images` input.  Slice 3 of the
/// metadata surface made this a runtime-discoverable value read
/// off `session.input-schemas()`; this const now only backs the
/// fallback path (host too old to publish a schema, or the
/// loaded graph declares symbolic H/W).
pub const DEFAULT_TARGET_SIZE: u32 = 640;

/// Grey padding value — same as Ultralytics' `LetterBox(fill_value=114)`.
pub const PAD_VALUE: u8 = 114;

/// Aspect-preserving resize onto a `target_size × target_size` canvas
/// with grey padding around the shorter dimension. Returns the resized
/// canvas as RGB HWC bytes plus the metadata `postprocess::coord_transform`
/// needs to undo the transform.
///
/// The resize itself is bilinear — same interpolation Ultralytics uses
/// (`cv2.resize(..., interpolation=cv2.INTER_LINEAR)`), and what the
/// Python `Image.resize(..., Image.BILINEAR)` reference in
/// `scratchpad/compute_reference.py` uses. Nearest-neighbour would be a
/// simpler implementation but produces measurably different detections
/// on high-detail inputs.
pub fn letterbox(
    rgb: &[u8],
    source_width: u32,
    source_height: u32,
    target_size: u32,
) -> Result<(Vec<u8>, LetterboxInfo), String> {
    if source_width == 0 || source_height == 0 {
        return Err(format!(
            "letterbox: zero-dim input {source_width}x{source_height}"
        ));
    }
    if target_size == 0 {
        return Err("letterbox: target_size must be > 0".into());
    }
    let expected = source_width as usize * source_height as usize * 3;
    if rgb.len() != expected {
        return Err(format!(
            "letterbox: rgb has {} bytes; expected {}x{}x3 = {}",
            rgb.len(),
            source_width,
            source_height,
            expected
        ));
    }

    let target = target_size;
    let scale = (target as f32 / source_width as f32)
        .min(target as f32 / source_height as f32);

    let new_w = ((source_width as f32 * scale).round() as u32).max(1);
    let new_h = ((source_height as f32 * scale).round() as u32).max(1);
    let pad_x = (target - new_w) / 2;
    let pad_y = (target - new_h) / 2;

    // Resize (bilinear) then paste centred onto a grey canvas.
    let resized = resize_bilinear_rgb(rgb, source_width, source_height, new_w, new_h);

    let mut canvas = vec![PAD_VALUE; (target as usize) * (target as usize) * 3];
    for y in 0..new_h {
        let dst_row = ((pad_y + y) as usize) * (target as usize) * 3
            + (pad_x as usize) * 3;
        let src_row = (y as usize) * (new_w as usize) * 3;
        let count = (new_w as usize) * 3;
        canvas[dst_row..dst_row + count]
            .copy_from_slice(&resized[src_row..src_row + count]);
    }

    Ok((
        canvas,
        LetterboxInfo {
            source_width,
            source_height,
            target_size: target,
            scale,
            pad_x,
            pad_y,
        },
    ))
}

/// Convert HWC RGB u8 pixel bytes to CHW f32 tensor data with values
/// pre-divided by 255. Length of output is `3 * width * height`.
///
/// Splitting normalise + tensor-layout into one function (rather than
/// two passes over the buffer) is deliberate — the buffer is typically
/// 3 * 640 * 640 = ~1.2 MB and one pass is measurably cheaper.
pub fn normalise_to_chw(
    hwc_rgb: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<f32>, String> {
    let expected = width as usize * height as usize * 3;
    if hwc_rgb.len() != expected {
        return Err(format!(
            "normalise_to_chw: input has {} bytes; expected {}x{}x3 = {}",
            hwc_rgb.len(),
            width,
            height,
            expected
        ));
    }
    let pixels = (width as usize) * (height as usize);
    let mut out = vec![0f32; pixels * 3];
    // Split output into three contiguous R, G, B planes and fill them
    // in one pass over the HWC input.
    let (r_plane, tail) = out.split_at_mut(pixels);
    let (g_plane, b_plane) = tail.split_at_mut(pixels);
    for i in 0..pixels {
        let base = i * 3;
        r_plane[i] = hwc_rgb[base] as f32 / 255.0;
        g_plane[i] = hwc_rgb[base + 1] as f32 / 255.0;
        b_plane[i] = hwc_rgb[base + 2] as f32 / 255.0;
    }
    Ok(out)
}

/// Bilinear resample of an RGB HWC image from `(sw, sh)` to `(dw, dh)`.
/// The mapping puts source and destination pixel *centres* at the same
/// normalised position — `x_src = (x_dst + 0.5) * sw/dw - 0.5` — same
/// as OpenCV / Pillow `BILINEAR` (`resize` in
/// `_imaging` / `imagingBilinear`), which is what the Python reference
/// in `scratchpad/compute_reference.py` uses.
///
/// Not vectorised. A 810x1080 → 480x640 resize takes ~1 ms native which
/// is negligible next to the ~80 ms YOLOv8n inference; wasm inside the
/// component adds maybe 3–4x. If this ever shows up in profiles the
/// natural next step is SIMD-128, but not for M10.
pub fn resize_bilinear_rgb(
    src: &[u8],
    sw: u32,
    sh: u32,
    dw: u32,
    dh: u32,
) -> Vec<u8> {
    let sw_f = sw as f32;
    let sh_f = sh as f32;
    let dw_f = dw as f32;
    let dh_f = dh as f32;

    let mut out = vec![0u8; (dw as usize) * (dh as usize) * 3];
    for y in 0..dh {
        let sy = ((y as f32 + 0.5) * sh_f / dh_f - 0.5).max(0.0);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let dy = sy - y0 as f32;

        for x in 0..dw {
            let sx = ((x as f32 + 0.5) * sw_f / dw_f - 0.5).max(0.0);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let dx = sx - x0 as f32;

            let idx = |xx: u32, yy: u32| -> usize {
                (yy as usize * sw as usize + xx as usize) * 3
            };
            let a = idx(x0, y0);
            let b = idx(x1, y0);
            let c = idx(x0, y1);
            let d = idx(x1, y1);

            let w00 = (1.0 - dx) * (1.0 - dy);
            let w10 = dx * (1.0 - dy);
            let w01 = (1.0 - dx) * dy;
            let w11 = dx * dy;

            let out_base = ((y as usize) * (dw as usize) + (x as usize)) * 3;
            for ch in 0..3 {
                let v = src[a + ch] as f32 * w00
                    + src[b + ch] as f32 * w10
                    + src[c + ch] as f32 * w01
                    + src[d + ch] as f32 * w11;
                out[out_base + ch] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden: 800x600 into 640x640 → scale 0.8, new 640x480, pad_x 0,
    /// pad_y 80. Numbers verified against Python:
    ///   `min(640/800, 640/600)` = 0.8
    ///   `round(800*0.8)` = 640, `round(600*0.8)` = 480
    ///   `(640-640)/2` = 0, `(640-480)/2` = 80
    #[test]
    fn letterbox_800x600_pads_top_and_bottom() {
        // A one-colour source is enough to exercise the geometry.
        let src = vec![200u8; 800 * 600 * 3];
        let (canvas, info) = letterbox(&src, 800, 600, DEFAULT_TARGET_SIZE).unwrap();
        assert_eq!(canvas.len(), 640 * 640 * 3);
        assert!((info.scale - 0.8).abs() < 1e-6, "scale {}", info.scale);
        assert_eq!(info.pad_x, 0);
        assert_eq!(info.pad_y, 80);
        // Top row is grey (padding), middle row is source colour.
        assert_eq!(canvas[0], PAD_VALUE);
        // Middle-row middle pixel is (200,200,200) after bilinear
        // resample of the flat input.
        let mid = (320 * 640 + 320) * 3;
        assert_eq!(canvas[mid], 200);
        assert_eq!(canvas[mid + 1], 200);
        assert_eq!(canvas[mid + 2], 200);
        // Bottom row is grey again.
        let bot = (639 * 640 + 320) * 3;
        assert_eq!(canvas[bot], PAD_VALUE);
    }

    /// Golden: 1080x810 → scale 640/1080 = 0.5925..., new 640x480,
    /// pad_x 0, pad_y 80. Matches the reference-detections computation
    /// upside-down (the actual test image is 810x1080; this test uses
    /// the transposed shape to cover the "wider than tall" branch).
    #[test]
    fn letterbox_1080x810_pads_top_and_bottom() {
        let src = vec![0u8; 1080 * 810 * 3];
        let (_canvas, info) = letterbox(&src, 1080, 810, DEFAULT_TARGET_SIZE).unwrap();
        let expected_scale = 640.0f32 / 1080.0;
        assert!(
            (info.scale - expected_scale).abs() < 1e-5,
            "scale {}",
            info.scale
        );
        assert_eq!(info.pad_x, 0);
        assert_eq!(info.pad_y, 80);
    }

    /// Golden: 810x1080 → scale 640/1080 = 0.5925..., new 480x640,
    /// pad_x 80, pad_y 0. Exact numbers from
    /// scratchpad/compute_reference.py's bus.jpg run.
    #[test]
    fn letterbox_matches_bus_jpg_reference() {
        let src = vec![0u8; 810 * 1080 * 3];
        let (_canvas, info) = letterbox(&src, 810, 1080, DEFAULT_TARGET_SIZE).unwrap();
        let expected_scale = 640.0f32 / 1080.0;
        assert!(
            (info.scale - expected_scale).abs() < 1e-5,
            "scale {} vs {}",
            info.scale,
            expected_scale
        );
        assert_eq!(info.pad_x, 80);
        assert_eq!(info.pad_y, 0);
    }

    /// 640x640 → identity: no scale, no pad.
    #[test]
    fn letterbox_square_input_is_identity_up_to_resample_rounding() {
        let src: Vec<u8> = (0..640 * 640 * 3).map(|i| i as u8).collect();
        let (canvas, info) = letterbox(&src, 640, 640, DEFAULT_TARGET_SIZE).unwrap();
        assert_eq!(info.scale, 1.0);
        assert_eq!(info.pad_x, 0);
        assert_eq!(info.pad_y, 0);
        assert_eq!(canvas.len(), src.len());
        // Bilinear at scale 1.0 is exact.
        assert_eq!(canvas, src);
    }

    #[test]
    fn letterbox_rejects_zero_dims() {
        assert!(letterbox(&[], 0, 100, DEFAULT_TARGET_SIZE).is_err());
        assert!(letterbox(&[], 100, 0, DEFAULT_TARGET_SIZE).is_err());
    }

    #[test]
    fn letterbox_rejects_wrong_byte_count() {
        let src = vec![0u8; 10];
        assert!(letterbox(&src, 100, 100, DEFAULT_TARGET_SIZE).is_err());
    }

    #[test]
    fn letterbox_rejects_zero_target_size() {
        let src = vec![0u8; 100 * 100 * 3];
        assert!(letterbox(&src, 100, 100, 0).is_err());
    }

    #[test]
    fn letterbox_accepts_non_640_target() {
        // Slice 3: a 320-target ONNX variant should preprocess to
        // a 320x320 canvas, not a hardcoded 640.
        let src = vec![100u8; 800 * 600 * 3];
        let (canvas, info) = letterbox(&src, 800, 600, 320).unwrap();
        assert_eq!(canvas.len(), 320 * 320 * 3);
        assert_eq!(info.target_size, 320);
        assert!((info.scale - 0.4).abs() < 1e-6, "scale {}", info.scale);
    }

    /// Golden: known 2x2 image → known f32 output, split across three
    /// planes (R, G, B). Verified against the Python reference:
    ///   pixel[0] = (255, 128, 0) → R=1.0 G=128/255 B=0.0
    ///   pixel[1] = (0, 64, 200) → R=0.0 G=64/255 B=200/255
    ///   pixel[2] = (10, 20, 30) → R=10/255 G=20/255 B=30/255
    ///   pixel[3] = (255, 255, 255) → R=1.0 G=1.0 B=1.0
    #[test]
    fn normalise_to_chw_splits_planes_and_divides_by_255() {
        // 2x2 HWC RGB
        let hwc: Vec<u8> = vec![
            255, 128, 0,
            0, 64, 200,
            10, 20, 30,
            255, 255, 255,
        ];
        let out = normalise_to_chw(&hwc, 2, 2).unwrap();
        assert_eq!(out.len(), 12);
        // R-plane
        assert!((out[0] - 1.0).abs() < 1e-6);
        assert!((out[1] - 0.0).abs() < 1e-6);
        assert!((out[2] - 10.0 / 255.0).abs() < 1e-6);
        assert!((out[3] - 1.0).abs() < 1e-6);
        // G-plane
        assert!((out[4] - 128.0 / 255.0).abs() < 1e-6);
        assert!((out[5] - 64.0 / 255.0).abs() < 1e-6);
        assert!((out[6] - 20.0 / 255.0).abs() < 1e-6);
        assert!((out[7] - 1.0).abs() < 1e-6);
        // B-plane
        assert!((out[8] - 0.0).abs() < 1e-6);
        assert!((out[9] - 200.0 / 255.0).abs() < 1e-6);
        assert!((out[10] - 30.0 / 255.0).abs() < 1e-6);
        assert!((out[11] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn normalise_to_chw_rejects_wrong_byte_count() {
        assert!(normalise_to_chw(&[0u8; 11], 2, 2).is_err());
    }
}
