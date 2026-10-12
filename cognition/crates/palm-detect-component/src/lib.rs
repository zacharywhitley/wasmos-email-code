//! §18 palm-detection wasm component — pipeline-shaped.
//!
//! Contract: consume a decoded RGB8 `image` record, run
//! wasi:nn inference against the palm-detect model, emit a
//! `detection-list`.  Model bytes are loaded from a
//! `wasi:filesystem` preopen — the compose harness preopens
//! the model directory at composition time.
//!
//! # Preprocessing
//!
//! Input `image.data` is width×height×3 RGB8 bytes.  We
//! bilinear-resize to 192×192 (MediaPipe palm-detect input
//! spec) and normalize to `[-1, +1]` via `(pixel/255 - 0.5) /
//! 0.5`.  Output is a `1×192×192×3` NHWC f32 tensor.
//!
//! # Decode
//!
//! MediaPipe palm-detect emits two output tensors:
//! `classificators` (896×1 sigmoid logits) and `regressors`
//! (896×18: 4 box params + 14 keypoint offsets).  v0.1 picks
//! the highest-scoring anchor's regressor slice and treats the
//! (cx, cy, w, h) params as normalized-frame coords —
//! mirroring the `wasi-nn-palm-detect-smoke` sibling's
//! simplified argmax variant.  Full 896-anchor SSD decode
//! with per-anchor prior box math + score-threshold + IoU-NMS
//! is a follow-on when the anchor table lands in-tree; the
//! §18 `nms` stage downstream already handles the box-list
//! pruning half of that.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "palm-detect-component",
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

    use bindings::exports::tegmentum::cognition_vision::detect::Guest as DetectGuest;
    use bindings::tegmentum::cognition_vision::types::{
        BoundingBox, Detection, DetectionList, Image, PixelFormat,
    };

    struct Component;

    /// MediaPipe palm-detect input spec.
    const INPUT_W: u32 = 192;
    const INPUT_H: u32 = 192;
    /// TFLite normalization for MediaPipe palm-detect:
    /// `(raw/255 - 0.5) / 0.5` → `[-1, +1]`.
    const NORM_MEAN: f32 = 0.5;
    const NORM_STD: f32 = 0.5;
    /// MediaPipe palm-detect regressor stride (4 box params +
    /// 14 keypoint offsets per anchor).  Unused keypoint
    /// offsets are dropped in v0.1.
    const REGRESSOR_STRIDE: usize = 18;
    /// TFLite input name — matches the exported palm-detect
    /// model's declared input.
    // MediaPipe's palm_detection_full.tflite names its single
    // input tensor `input_1` (per `wasi-nn: unknown input name
    // 'input' (expected one of ["input_1"])`).  A generic
    // "guess from model" fallback lives in litert-runtime-
    // native's compute path but isn't reached before the guest
    // side rejects.  Hardcode to the canonical name.
    const INPUT_NAME: &str = "input_1";

    /// Fixed file name inside the preopened model directory.
    /// The compose harness preopens
    /// `cognition-models/hand-landmark/` (or the caller's
    /// override) at composition time; this component reads
    /// `<preopen>/palm-detect.tflite` from that directory.
    const MODEL_FILENAME: &str = "palm-detect.tflite";

    fn wasi_nn_err(prefix: &str, e: &WasiNnError) -> String {
        format!("{prefix}: wasi:nn {:?}: {}", e.code(), e.data())
    }

    /// Look up the first `wasi:filesystem` preopen and read
    /// `palm-detect.tflite` from it.  A single preopen is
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
        // wasi:filesystem/types.read(len, offset) may return a
        // short read — the returned buffer is AT MOST `len`
        // bytes, not necessarily `len`.  A previous version
        // read once and used whatever came back, producing a
        // truncated .tflite whose flatbuffer header still
        // validated but whose body was cut off →
        // `TfLiteModelCreate returned null — bytes not a valid
        // .tflite flatbuffer`.  Loop until we've consumed the
        // whole file per stat.size or the descriptor reports
        // EOF.  See
        // crates/cognition-hand-landmark-runner/docs/CUSTOM-OPS.md
        // for the diagnosis trail (§4 Phase B).
        let mut bytes = Vec::with_capacity(stat.size as usize);
        while (bytes.len() as u64) < stat.size {
            let offset = bytes.len() as u64;
            let want = stat.size - offset;
            let (chunk, eof) = file
                .read(want, offset)
                .map_err(|e| format!("read {MODEL_FILENAME}: {e:?}"))?;
            if chunk.is_empty() {
                // Short read of zero without eof would be a
                // filesystem misbehavior; treat as terminal to
                // avoid an infinite loop.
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
    /// `INPUT_W × INPUT_H`, followed by TFLite normalization
    /// to `[-1, +1]` NHWC f32.  Returns a flat `Vec<f32>` of
    /// `INPUT_W * INPUT_H * 3` values in row-major
    /// `(row, col, channel)` order.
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
            // Center-tap: map dst pixel center → src pixel
            // center.  Standard OpenCV-style bilinear.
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
                    // TFLite normalize.
                    let n = (px / 255.0 - NORM_MEAN) / NORM_STD;
                    out.push(n);
                }
            }
        }
        Ok(out)
    }

    /// Cast a `RGB8`/`RGBA8`/`BGR8` decoded-pixel buffer to
    /// row-major RGB8 (dropping alpha or swapping channel
    /// order as needed).  The palm-detect model expects RGB8;
    /// other layouts pass through this conversion first.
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

    fn sigmoid(x: f32) -> f32 {
        1.0 / (1.0 + (-x).exp())
    }

    /// Simplified SSD decode — pick the highest-scoring
    /// anchor, treat its regressor's (cx, cy, w, h) as
    /// normalized-frame box coords.  Same v0.1 shape as the
    /// smoke component; upgraded to a full 896-anchor decode
    /// once the anchor table lands.
    fn decode_ssd_argmax(
        classificators: &[f32],
        regressors: &[f32],
    ) -> DetectionList {
        if classificators.is_empty() || regressors.is_empty() {
            return DetectionList { detections: Vec::new() };
        }
        let (best_i, best_logit) = classificators.iter().enumerate().fold(
            (0usize, f32::NEG_INFINITY),
            |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) },
        );
        let score = sigmoid(best_logit);
        let base = best_i * REGRESSOR_STRIDE;
        if base + 4 > regressors.len() {
            return DetectionList { detections: Vec::new() };
        }
        let cx = regressors[base];
        let cy = regressors[base + 1];
        let w = regressors[base + 2];
        let h = regressors[base + 3];
        let x = cx - w * 0.5;
        let y = cy - h * 0.5;
        DetectionList {
            detections: vec![Detection {
                bbox: BoundingBox {
                    x,
                    y,
                    width: w,
                    height: h,
                    confidence: score,
                },
                class_id: 0,
                label: "palm".into(),
                score,
            }],
        }
    }

    impl DetectGuest for Component {
        fn detect(input: Image) -> DetectionList {
            match run(input) {
                Ok(list) => list,
                // The detect interface's return type is
                // `detection-list` (no error arm), so any
                // failure surfaces as an empty list — the
                // caller's downstream NMS + RoI stages treat
                // an empty detection-list as "no hands" and
                // skip the RoI + landmarks work for the
                // frame.  A stderr trace lets the harness
                // still see the failure.
                Err(e) => {
                    let _ = writeln_stderr(&format!(
                        "palm-detect-component: {e}"
                    ));
                    DetectionList { detections: Vec::new() }
                }
            }
        }
    }

    fn run(input: Image) -> Result<DetectionList, String> {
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

        // MediaPipe palm-detect emits `classificators` (…×1)
        // and `regressors` (…×18); disambiguate by the
        // trailing dim.
        let mut classificators: Vec<f32> = Vec::new();
        let mut regressors: Vec<f32> = Vec::new();
        for (_name, tensor) in outputs {
            let dims = tensor.dimensions();
            let bytes = tensor.data();
            let floats = le_bytes_to_f32s(&bytes);
            let stride = dims.last().copied().unwrap_or(1) as usize;
            if stride <= 2 && classificators.is_empty() {
                classificators = floats;
            } else if regressors.is_empty() {
                regressors = floats;
            }
        }
        Ok(decode_ssd_argmax(&classificators, &regressors))
    }

    fn writeln_stderr(msg: &str) -> Result<(), std::io::Error> {
        use std::io::Write as _;
        writeln!(std::io::stderr(), "{msg}")
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
