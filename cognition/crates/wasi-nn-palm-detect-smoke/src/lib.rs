//! §18 palm-detection wasm component.
//!
//! Component contract:
//! 1. Read image bytes from `image-path` via wasi:filesystem.
//! 2. Decode + preprocess via `wasmos:image/image.to-tensor`
//!    to a 192×192 NHWC f32 tensor normalized to `[-1, +1]`
//!    (Google's MobileNetV2-SSD convention for MediaPipe
//!    palm-detect).
//! 3. Read model bytes from `model-path`.
//! 4. `wasi:nn::graph::load` + `init-execution-context` +
//!    `compute`.  The runtime lane is chosen at compose time
//!    by the wasi:nn satisfier.
//! 5. Decode SSD outputs — for MediaPipe palm-detect the
//!    model emits `regressors` (896 × 18 anchor-relative box
//!    parameters) and `classificators` (896 × 1 sigmoid
//!    logits).  This slice decodes a simplified single-box
//!    argmax variant: the highest-scoring anchor becomes the
//!    single output detection.  Full 896-anchor SSD decode +
//!    per-anchor prior box math is a follow-on when the
//!    anchor table lands in-tree.
//! 6. Return a detection-list.

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-palm-detect-smoke",
            path: "wit",
            generate_all,
        });
    }

    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    use bindings::wasmos::image::image::{self as wimg, Filter};
    use bindings::wasmos::image::types::{
        ImageFormat, Normalization, PixelDtype, PixelLayout, TensorLayout, TensorPayload,
        TensorSpec,
    };

    use bindings::exports::tegmentum::wasi_nn_palm_detect_smoke::tester::{
        BoundingBox as WitBoundingBox, Detection as WitDetection,
        DetectionList as WitDetectionList, Guest as TesterGuest,
    };

    struct Component;

    /// MediaPipe palm-detect input spec.
    const INPUT_W: u32 = 192;
    const INPUT_H: u32 = 192;

    /// TFLite convention for MediaPipe palm-detect —
    /// `(raw/255 - 0.5) / 0.5` → `[-1, +1]` range.
    const TFLITE_MEAN: [f32; 3] = [0.5, 0.5, 0.5];
    const TFLITE_STD: [f32; 3] = [0.5, 0.5, 0.5];

    /// TFLite input name — matches the MediaPipe hand palm
    /// TFLite model's declared input.
    const INPUT_NAME: &str = "input";

    fn wasi_err_string(e: &WasiError) -> String {
        format!("wasi:nn error {:?}: {}", e.code(), e.data())
    }

    fn image_err_string(e: &wimg::ImageError) -> String {
        format!("wasmos:image error: {e:?}")
    }

    fn parse_encoding(hint: &str) -> GraphEncoding {
        match hint.to_lowercase().as_str() {
            "" | "tensorflowlite" | "tflite" => GraphEncoding::Tensorflowlite,
            "onnx" => GraphEncoding::Onnx,
            "pytorch" | "pte" => GraphEncoding::Pytorch,
            _ => GraphEncoding::Autodetect,
        }
    }

    fn tensor_payload_to_bytes(p: &TensorPayload) -> (Vec<u8>, TensorType) {
        match p {
            TensorPayload::Float32(vs) => {
                let mut out = Vec::with_capacity(vs.len() * 4);
                for v in vs {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                (out, TensorType::Fp32)
            }
            TensorPayload::Uint8(vs) => (vs.clone(), TensorType::U8),
            _ => (Vec::new(), TensorType::Fp32),
        }
    }

    fn bytes_to_f32s(v: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(v.len() / 4);
        for chunk in v.chunks_exact(4) {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(chunk);
            out.push(f32::from_le_bytes(buf));
        }
        out
    }

    /// Preprocess an image file into a 192×192 NHWC f32 tensor
    /// in `[-1, +1]` range.
    fn preprocess_to_tensor(image_bytes: &[u8]) -> Result<TensorPayload, String> {
        let image = wimg::decode(image_bytes, ImageFormat::Auto)
            .map_err(|e| format!("decode: {}", image_err_string(&e)))?;
        let spec = TensorSpec {
            target_layout: PixelLayout::Rgb,
            tensor_layout: TensorLayout::Nhwc,
            resize: Some((INPUT_W, INPUT_H, Filter::Lanczos)),
            normalization: Normalization {
                mean: TFLITE_MEAN.to_vec(),
                std: TFLITE_STD.to_vec(),
                apply_uint8_scale: true,
            },
            output_dtype: PixelDtype::Float32,
        };
        image
            .to_tensor(&spec)
            .map_err(|e| format!("to-tensor: {}", image_err_string(&e)))
    }

    /// Simplified SSD decode — pick the highest-scoring anchor
    /// from `classificators` (sigmoid logits), read the
    /// corresponding 18-parameter regressor slice from
    /// `regressors`, translate into a normalized bounding box.
    ///
    /// v0.1 emits a single detection.  A follow-on adds the
    /// full 896-anchor SSD post-process with per-anchor prior
    /// box math + NMS-hint threshold.
    fn decode_ssd_argmax(
        classificators: &[f32],
        regressors: &[f32],
    ) -> WitDetectionList {
        if classificators.is_empty() || regressors.is_empty() {
            return WitDetectionList { detections: Vec::new() };
        }
        // Find argmax over the sigmoid logits.
        let (best_i, best_logit) = classificators
            .iter()
            .enumerate()
            .fold((0usize, f32::NEG_INFINITY), |(bi, bv), (i, v)| {
                if *v > bv { (i, *v) } else { (bi, bv) }
            });
        let score = sigmoid(best_logit);
        // MediaPipe palm-detect regressor stride = 18 (4 box
        // params + 14 keypoint offsets — we ignore the
        // keypoints in this slice).  Box params are (cx, cy,
        // w, h) in ANCHOR-RELATIVE space; without the anchor
        // table we can only approximate by treating them as
        // normalized coords.  Real anchor decode lands with
        // the follow-on.
        let stride = 18;
        let base = best_i * stride;
        if base + 4 > regressors.len() {
            return WitDetectionList { detections: Vec::new() };
        }
        let cx = regressors[base];
        let cy = regressors[base + 1];
        let w = regressors[base + 2];
        let h = regressors[base + 3];
        // Convert (cx, cy, w, h) → (x, y, w, h).
        let x = cx - w * 0.5;
        let y = cy - h * 0.5;
        WitDetectionList {
            detections: vec![WitDetection {
                bbox: WitBoundingBox {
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

    fn sigmoid(x: f32) -> f32 {
        1.0 / (1.0 + (-x).exp())
    }

    impl TesterGuest for Component {
        fn detect(
            image_path: String,
            model_path: String,
        ) -> Result<WitDetectionList, String> {
            let (model_path_clean, encoding) = match model_path.split_once("?encoding=") {
                Some((p, hint)) => (p.to_string(), parse_encoding(hint)),
                None => (model_path, GraphEncoding::Tensorflowlite),
            };

            let image_bytes =
                std::fs::read(&image_path).map_err(|e| format!("read {image_path}: {e}"))?;
            let tensor_payload = preprocess_to_tensor(&image_bytes)?;
            let (input_bytes, input_ty) = tensor_payload_to_bytes(&tensor_payload);

            let model_bytes = std::fs::read(&model_path_clean)
                .map_err(|e| format!("read {model_path_clean}: {e}"))?;
            let g = graph::load(&[model_bytes], encoding, ExecutionTarget::Cpu)
                .map_err(|e| format!("graph::load: {}", wasi_err_string(&e)))?;
            let ctx = g
                .init_execution_context()
                .map_err(|e| format!("init-execution-context: {}", wasi_err_string(&e)))?;

            let input_dims: &[u32] = &[1, INPUT_H, INPUT_W, 3];
            let input_tensor = Tensor::new(input_dims, input_ty, &input_bytes);
            let outputs = ctx
                .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
                .map_err(|e| format!("compute: {}", wasi_err_string(&e)))?;

            // MediaPipe palm-detect emits two tensors —
            // `classificators` (896 × 1) and `regressors`
            // (896 × 18).  Ordering is model-defined; we take
            // the one with the SMALLER dim-1 as classificators.
            let mut classificators: Vec<f32> = Vec::new();
            let mut regressors: Vec<f32> = Vec::new();
            for (_name, tensor) in outputs {
                let dims = tensor.dimensions();
                let bytes = tensor.data();
                let floats = bytes_to_f32s(&bytes);
                let stride = dims.last().copied().unwrap_or(1) as usize;
                if stride == 1 || stride == 2 {
                    if classificators.is_empty() {
                        classificators = floats;
                    }
                } else if regressors.is_empty() {
                    regressors = floats;
                }
            }
            Ok(decode_ssd_argmax(&classificators, &regressors))
        }
    }

    impl bindings::exports::wasi::cli::run::Guest for Component {
        fn run() -> Result<(), ()> {
            let args: Vec<String> = std::env::args().collect();
            let image_path = args.get(1).cloned().unwrap_or_default();
            let model_path = args.get(2).cloned().unwrap_or_default();
            if image_path.is_empty() || model_path.is_empty() {
                eprintln!(
                    "usage: wasi-nn-palm-detect-smoke <image-path> <model-path>[?encoding=<enc>]"
                );
                return Err(());
            }
            match <Component as TesterGuest>::detect(image_path, model_path) {
                Ok(list) => {
                    println!("DETECTIONS={}", list.detections.len());
                    for (i, d) in list.detections.iter().enumerate() {
                        println!(
                            "DET[{i}] score={:.4} bbox=({:.4},{:.4},{:.4},{:.4})",
                            d.score, d.bbox.x, d.bbox.y, d.bbox.width, d.bbox.height,
                        );
                    }
                    Ok(())
                }
                Err(e) => {
                    eprintln!("wasi-nn-palm-detect-smoke: FAILED: {e}");
                    Err(())
                }
            }
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
