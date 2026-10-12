//! §18 hand-landmark model wasm component — pipeline-shaped.
//!
//! Contract: consume a decoded RGB8 `image` record (typically
//! the RoI-cropped 224×224 image produced by
//! `resize-normalize`), run wasi:nn inference against the
//! MediaPipe hand-landmark model, emit a 21-point
//! `landmark-list` in normalized `[0, 1]` RoI-space
//! coordinates.  Downstream `coord-map` reprojects onto the
//! source frame; downstream `tracker` applies temporal
//! smoothing.
//!
//! # Preprocessing
//!
//! Input `image.data` is width×height×3 RGB8 bytes.  We
//! bilinear-resize to 224×224 (MediaPipe hand-landmark input
//! spec) and normalize to `[0, 1]` via `pixel / 255`.
//! Output is a `1×224×224×3` NHWC f32 tensor.
//!
//! # Decode
//!
//! MediaPipe hand-landmark emits multiple output tensors:
//! - `ld_21_3d` (or similar) — 63 floats = 21 × (x, y, z) in
//!   normalized `[0, 1]` RoI coordinates.
//! - `output_handflag` — one f32 confidence.
//! - `output_handedness` — one f32 left/right score.
//!
//! v0.1's decode consumes the first tensor of length ≥ 63 as
//! the landmark triples and takes any length-1 tensor as the
//! per-hand visibility scalar (broadcast to every keypoint).
//! Downstream `landmarks-decode` does the z-scaling +
//! visibility remapping the interface promises.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "landmarks-model-component",
            path: "wit",
            generate_all,
        });
    }

    use bindings::wasi::filesystem::preopens::get_directories;
    use bindings::wasi::filesystem::types::{
        DescriptorFlags, OpenFlags, PathFlags,
    };
    use bindings::wasi::nn::errors::Error as WasiNnError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    use bindings::exports::tegmentum::cognition_vision::landmarks::Guest as LandmarksGuest;
    use bindings::tegmentum::cognition_vision::types::{
        Image, Landmark, LandmarkList, PixelFormat,
    };

    struct Component;

    /// MediaPipe hand-landmark input spec.
    const INPUT_W: u32 = 224;
    const INPUT_H: u32 = 224;
    /// MediaPipe hand-landmark normalization: `pixel / 255` →
    /// `[0, 1]` range (identity mean/std after uint8 scale).
    const NORM_MEAN: f32 = 0.0;
    const NORM_STD: f32 = 1.0;
    /// TFLite input name — matches the exported landmark
    /// model's declared input.
    // MediaPipe's hand_landmark_full.tflite names its single
    // input tensor `input_1` (verified via flatc inspection).
    // See palm-detect-component/src/lib.rs for the same fix.
    const INPUT_NAME: &str = "input_1";
    /// MediaPipe hand-landmark topology count.  Face-mesh (468)
    /// or pose (33) sibling components pick a different
    /// constant.
    const N_LANDMARKS: usize = 21;

    /// Fixed file name inside the preopened model directory.
    /// The compose harness preopens
    /// `cognition-models/hand-landmark/` (or the caller's
    /// override) at composition time; this component reads
    /// `<preopen>/landmarks-model.tflite` from that directory.
    const MODEL_FILENAME: &str = "landmarks-model.tflite";

    fn wasi_nn_err(prefix: &str, e: &WasiNnError) -> String {
        format!("{prefix}: wasi:nn {:?}: {}", e.code(), e.data())
    }

    /// Look up the first `wasi:filesystem` preopen and read
    /// `landmarks-model.tflite` from it.  Single preopen is
    /// enough for v0.1; a follow-on can dispatch by preopen
    /// name once the compose harness routes multiple model
    /// directories.
    fn load_model_bytes() -> Result<Vec<u8>, String> {
        let dirs = get_directories();
        let (dir, _prefix) = dirs
            .first()
            .ok_or_else(|| "no wasi:filesystem preopens configured".to_string())?;
        let file = dir
            .open_at(
                PathFlags::empty(),
                MODEL_FILENAME,
                OpenFlags::empty(),
                DescriptorFlags::READ,
            )
            .map_err(|e| format!("open {MODEL_FILENAME}: {e:?}"))?;
        let stat = file
            .stat()
            .map_err(|e| format!("stat {MODEL_FILENAME}: {e:?}"))?;
        // Loop the read — wasi:filesystem's read() may return
        // short reads.  See palm-detect-component/src/lib.rs
        // for the same fix + full rationale, and
        // crates/cognition-hand-landmark-runner/docs/CUSTOM-OPS.md
        // for the diagnosis trail.
        let mut bytes = Vec::with_capacity(stat.size as usize);
        while (bytes.len() as u64) < stat.size {
            let offset = bytes.len() as u64;
            let want = stat.size - offset;
            let (chunk, eof) = file
                .read(want, offset)
                .map_err(|e| format!("read {MODEL_FILENAME}: {e:?}"))?;
            if chunk.is_empty() {
                break;
            }
            bytes.extend_from_slice(&chunk);
            if eof {
                break;
            }
        }
        Ok(bytes)
    }

    /// Pure-Rust bilinear resize of an RGB8 pixel buffer to
    /// `INPUT_W × INPUT_H`, followed by MediaPipe hand-landmark
    /// normalization to `[0, 1]` NHWC f32.  Returns a flat
    /// `Vec<f32>` of `INPUT_W * INPUT_H * 3` values in
    /// row-major `(row, col, channel)` order.
    fn resize_normalize_rgb8(
        src: &[u8],
        src_w: u32,
        src_h: u32,
    ) -> Result<Vec<f32>, String> {
        if src.len() != (src_w as usize) * (src_h as usize) * 3 {
            return Err(format!(
                "image data length {} != {}×{}×3",
                src.len(),
                src_w,
                src_h
            ));
        }
        if src_w == 0 || src_h == 0 {
            return Err("image has zero width or height".into());
        }

        let sw = src_w as f32;
        let sh = src_h as f32;
        let dw = INPUT_W as f32;
        let dh = INPUT_H as f32;

        let mut out = Vec::with_capacity((INPUT_W * INPUT_H * 3) as usize);
        for dy in 0..INPUT_H {
            let sy = (dy as f32 + 0.5) * sh / dh - 0.5;
            let sy0 = sy.floor().max(0.0) as u32;
            let sy1 = (sy0 + 1).min(src_h - 1);
            let wy = (sy - sy0 as f32).clamp(0.0, 1.0);
            for dx in 0..INPUT_W {
                let sx = (dx as f32 + 0.5) * sw / dw - 0.5;
                let sx0 = sx.floor().max(0.0) as u32;
                let sx1 = (sx0 + 1).min(src_w - 1);
                let wx = (sx - sx0 as f32).clamp(0.0, 1.0);
                for c in 0..3 {
                    let p00 =
                        src[((sy0 * src_w + sx0) * 3 + c) as usize] as f32;
                    let p01 =
                        src[((sy0 * src_w + sx1) * 3 + c) as usize] as f32;
                    let p10 =
                        src[((sy1 * src_w + sx0) * 3 + c) as usize] as f32;
                    let p11 =
                        src[((sy1 * src_w + sx1) * 3 + c) as usize] as f32;
                    let top = p00 * (1.0 - wx) + p01 * wx;
                    let bot = p10 * (1.0 - wx) + p11 * wx;
                    let px = top * (1.0 - wy) + bot * wy;
                    let n = (px / 255.0 - NORM_MEAN) / NORM_STD;
                    out.push(n);
                }
            }
        }
        Ok(out)
    }

    /// Cast a `RGB8`/`RGBA8`/`BGR8`/`Gray8` decoded-pixel
    /// buffer to row-major RGB8.
    fn to_rgb8(image: &Image) -> Result<Vec<u8>, String> {
        let w = image.width;
        let h = image.height;
        let expected = (w as usize) * (h as usize);
        match image.format {
            PixelFormat::Rgb8 => {
                if image.data.len() != expected * 3 {
                    return Err("rgb8 length mismatch".into());
                }
                Ok(image.data.clone())
            }
            PixelFormat::Rgba8 => {
                if image.data.len() != expected * 4 {
                    return Err("rgba8 length mismatch".into());
                }
                let mut out = Vec::with_capacity(expected * 3);
                for chunk in image.data.chunks_exact(4) {
                    out.extend_from_slice(&chunk[..3]);
                }
                Ok(out)
            }
            PixelFormat::Bgr8 => {
                if image.data.len() != expected * 3 {
                    return Err("bgr8 length mismatch".into());
                }
                let mut out = Vec::with_capacity(expected * 3);
                for chunk in image.data.chunks_exact(3) {
                    out.extend_from_slice(&[chunk[2], chunk[1], chunk[0]]);
                }
                Ok(out)
            }
            PixelFormat::Gray8 => {
                if image.data.len() != expected {
                    return Err("gray8 length mismatch".into());
                }
                let mut out = Vec::with_capacity(expected * 3);
                for &g in &image.data {
                    out.extend_from_slice(&[g, g, g]);
                }
                Ok(out)
            }
            PixelFormat::Gray16 => Err("gray16 input not supported".into()),
        }
    }

    fn f32s_to_le_bytes(v: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(v.len() * 4);
        for x in v {
            out.extend_from_slice(&x.to_le_bytes());
        }
        out
    }

    fn le_bytes_to_f32s(v: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(v.len() / 4);
        for chunk in v.chunks_exact(4) {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(chunk);
            out.push(f32::from_le_bytes(buf));
        }
        out
    }

    /// Decode a `≥ 63`-float tensor into 21 landmarks with
    /// (x, y, z) in normalized `[0, 1]` RoI coordinates.
    /// `visibility_scalar` (from any length-1 output tensor —
    /// MediaPipe's `output_handflag`) applies uniformly to
    /// every keypoint.
    fn decode_landmarks(
        landmark_tensor: &[f32],
        visibility_scalar: f32,
    ) -> LandmarkList {
        if landmark_tensor.len() < N_LANDMARKS * 3 {
            return LandmarkList { landmarks: Vec::new() };
        }
        let landmarks = (0..N_LANDMARKS)
            .map(|i| Landmark {
                x: landmark_tensor[i * 3],
                y: landmark_tensor[i * 3 + 1],
                z: landmark_tensor[i * 3 + 2],
                visibility: visibility_scalar,
            })
            .collect();
        LandmarkList { landmarks }
    }

    impl LandmarksGuest for Component {
        fn landmarks(input: Image) -> LandmarkList {
            match run(input) {
                Ok(list) => list,
                // The landmarks interface's return type is
                // `landmark-list` (no error arm), so any
                // failure surfaces as an empty list.  The
                // downstream `landmarks-decode` +
                // `coord-map` + `tracker` chain all treat an
                // empty list as "no landmarks this frame" and
                // pass through.  A stderr trace lets the
                // harness still see the failure.
                Err(e) => {
                    let _ = writeln_stderr(&format!(
                        "landmarks-model-component: {e}"
                    ));
                    LandmarkList { landmarks: Vec::new() }
                }
            }
        }
    }

    fn run(input: Image) -> Result<LandmarkList, String> {
        let src_w = input.width;
        let src_h = input.height;
        let rgb8 = to_rgb8(&input)?;
        let tensor_f32 = resize_normalize_rgb8(&rgb8, src_w, src_h)?;
        let input_bytes = f32s_to_le_bytes(&tensor_f32);

        let model_bytes = load_model_bytes()?;
        let g = graph::load(
            &[model_bytes],
            GraphEncoding::Tensorflowlite,
            ExecutionTarget::Cpu,
        )
        .map_err(|e| wasi_nn_err("graph::load", &e))?;
        let ctx = g
            .init_execution_context()
            .map_err(|e| wasi_nn_err("init-execution-context", &e))?;

        let dims: &[u32] = &[1, INPUT_H, INPUT_W, 3];
        let tensor = Tensor::new(dims, TensorType::Fp32, &input_bytes);
        let outputs = ctx
            .compute(vec![(INPUT_NAME.to_string(), tensor)])
            .map_err(|e| wasi_nn_err("compute", &e))?;

        // Scan outputs — first tensor of length ≥ 63 becomes
        // the landmark triples; first length-1 tensor becomes
        // the visibility scalar.
        let mut landmark_tensor: Vec<f32> = Vec::new();
        let mut visibility_scalar: f32 = 1.0;
        for (_name, tensor) in outputs {
            let floats = le_bytes_to_f32s(&tensor.data());
            if floats.len() >= N_LANDMARKS * 3 && landmark_tensor.is_empty() {
                landmark_tensor = floats;
            } else if floats.len() == 1 {
                visibility_scalar = floats[0];
            }
        }
        Ok(decode_landmarks(&landmark_tensor, visibility_scalar))
    }

    fn writeln_stderr(msg: &str) -> Result<(), std::io::Error> {
        use std::io::Write as _;
        writeln!(std::io::stderr(), "{msg}")
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
