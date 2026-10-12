//! §18 hand-landmark model wasm component.
//!
//! Component contract:
//! 1. Read image bytes from `image-path`.
//! 2. Decode + preprocess to a 224×224 NHWC f32 tensor in
//!    `[0, 1]` range (MediaPipe hand-landmark convention).
//! 3. Load model + run wasi:nn::compute.
//! 4. Decode the output tensor(s) into a 21-point
//!    landmark-list.  MediaPipe hand-landmark emits multiple
//!    output tensors:
//!    - `ld_21_3d` (or similar) — 63 floats = 21 × (x, y, z)
//!      in normalized `[0, 1]` coordinates.
//!    - `output_handflag` — one f32 confidence.
//!    - `output_handedness` — one f32 left/right score.
//!
//!    This component's decoder consumes the first 63-float
//!    tensor it finds and treats it as the (x, y, z) triple
//!    stream.  Visibility defaults to the handflag confidence
//!    if a matching 1-D tensor exists; otherwise 1.0.

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-landmarks-model-smoke",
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

    use bindings::exports::tegmentum::wasi_nn_landmarks_model_smoke::tester::{
        Guest as TesterGuest, Landmark as WitLandmark, LandmarkList as WitLandmarkList,
    };

    struct Component;

    const INPUT_W: u32 = 224;
    const INPUT_H: u32 = 224;

    /// Identity mean/std → normalization pass-through, but the
    /// `apply_uint8_scale: true` still divides bytes by 255.
    /// Result is `[0, 1]` — the MediaPipe hand-landmark
    /// convention.
    const IDENTITY_MEAN: [f32; 3] = [0.0, 0.0, 0.0];
    const IDENTITY_STD: [f32; 3] = [1.0, 1.0, 1.0];

    const INPUT_NAME: &str = "input";

    /// Landmark count for MediaPipe hand-landmark.  Face-mesh
    /// (468) or pose (33) callers would build a sibling
    /// component with a different constant.
    const N_LANDMARKS: usize = 21;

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

    fn preprocess_to_tensor(image_bytes: &[u8]) -> Result<TensorPayload, String> {
        let image = wimg::decode(image_bytes, ImageFormat::Auto)
            .map_err(|e| format!("decode: {}", image_err_string(&e)))?;
        let spec = TensorSpec {
            target_layout: PixelLayout::Rgb,
            tensor_layout: TensorLayout::Nhwc,
            resize: Some((INPUT_W, INPUT_H, Filter::Lanczos)),
            normalization: Normalization {
                mean: IDENTITY_MEAN.to_vec(),
                std: IDENTITY_STD.to_vec(),
                apply_uint8_scale: true,
            },
            output_dtype: PixelDtype::Float32,
        };
        image
            .to_tensor(&spec)
            .map_err(|e| format!("to-tensor: {}", image_err_string(&e)))
    }

    /// Decode a 63-float tensor into 21 landmarks with (x, y, z)
    /// in normalized `[0, 1]` coordinates.  `visibility_scalar`
    /// (from the `output_handflag` tensor when present) applies
    /// uniformly to every keypoint — MediaPipe emits per-hand
    /// confidence rather than per-keypoint.
    fn decode_landmarks(landmark_tensor: &[f32], visibility_scalar: f32) -> WitLandmarkList {
        if landmark_tensor.len() < N_LANDMARKS * 3 {
            return WitLandmarkList { landmarks: Vec::new() };
        }
        let landmarks = (0..N_LANDMARKS)
            .map(|i| WitLandmark {
                x: landmark_tensor[i * 3],
                y: landmark_tensor[i * 3 + 1],
                z: landmark_tensor[i * 3 + 2],
                visibility: visibility_scalar,
            })
            .collect();
        WitLandmarkList { landmarks }
    }

    impl TesterGuest for Component {
        fn landmarks(
            image_path: String,
            model_path: String,
        ) -> Result<WitLandmarkList, String> {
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

            // Scan outputs — the 63-float one (or larger, in
            // case the model bundles other data alongside)
            // becomes the landmark tensor; the shortest 1-float
            // tensor becomes visibility.
            let mut landmark_tensor: Vec<f32> = Vec::new();
            let mut visibility_scalar: f32 = 1.0;
            for (_name, tensor) in outputs {
                let floats = bytes_to_f32s(&tensor.data());
                if floats.len() >= N_LANDMARKS * 3 && landmark_tensor.is_empty() {
                    landmark_tensor = floats;
                } else if floats.len() == 1 {
                    visibility_scalar = floats[0];
                }
            }
            Ok(decode_landmarks(&landmark_tensor, visibility_scalar))
        }
    }

    impl bindings::exports::wasi::cli::run::Guest for Component {
        fn run() -> Result<(), ()> {
            let args: Vec<String> = std::env::args().collect();
            let image_path = args.get(1).cloned().unwrap_or_default();
            let model_path = args.get(2).cloned().unwrap_or_default();
            if image_path.is_empty() || model_path.is_empty() {
                eprintln!(
                    "usage: wasi-nn-landmarks-model-smoke <image-path> <model-path>[?encoding=<enc>]"
                );
                return Err(());
            }
            match <Component as TesterGuest>::landmarks(image_path, model_path) {
                Ok(list) => {
                    println!("LANDMARKS={}", list.landmarks.len());
                    for (i, lm) in list.landmarks.iter().enumerate() {
                        println!(
                            "LM[{i}] xyz=({:.4},{:.4},{:.4}) vis={:.4}",
                            lm.x, lm.y, lm.z, lm.visibility,
                        );
                    }
                    Ok(())
                }
                Err(e) => {
                    eprintln!("wasi-nn-landmarks-model-smoke: FAILED: {e}");
                    Err(())
                }
            }
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
