//! text-detect-component — CRAFT / DBNet / PP-OCR-shaped text-
//! region detector as a wasi-p2 component.
//!
//! # Status: pipeline live end-to-end
//!
//! Four pieces wired:
//!
//!   * `preprocess.rs` — ratio-preserving resize + stride-32 pad
//!     + VGG-ImageNet normalize + HWC→CHW.  Produces the
//!     `[1, 3, target_h, target_w]` f32 tensor CRAFT ingests.
//!   * `config.rs` — JaidedAI-shaped `preprocessor_config.json`
//!     parser with CRAFT_DEFAULT fallbacks.
//!   * `postprocess.rs` — heatmap → union-find connected
//!     components → per-region bounding boxes.  Handles CRAFT's
//!     two-map affinity gluing.
//!   * Guest `detect` (this file) — wires the three: `inf::load`
//!     → preprocess → `inf::invoke("main", pixel_values=...)` →
//!     split the two channels of the output tensor → postprocess
//!     → scale-back to source-image coordinates.  Emits
//!     `Vec<Detection>` where each entry has `label=""`,
//!     `confidence=max_region_score`, and `box=source-space bbox`.
//!
//! # Composition shape
//!
//! Same as `trocr-recognize-component`.  Under `wac plug`, the
//! inference-provider import gets satisfied by
//! `inference-provider-ort`; the composed artifact's boundary
//! carries `host:onnx-runtime` + `wasi:*` + `cancel`.  A
//! future `ocr-pipeline-composed-host` runner drives it.
//!
//! # Under the unified detection model
//!
//! Text detection is object detection where the "object" is a
//! text region.  Each returned `Detection` has:
//!
//!   * `label`      = "" (the detector doesn't know what the
//!                   text SAYS, only where it is)
//!   * `confidence` = per-region heatmap score (or a stub 1.0
//!                   when the model doesn't emit scores)
//!   * `box`        = axis-aligned bbox in pixel space
//!
//! Downstream `ocr-pipeline-component` composes this guest with
//! a text-recognizer (trocr / tesseract) to fill in the labels
//! per box.

// Pure-Rust modules the wasm-boundary Guest impl will call once
// the encoder wire lands.  Kept target-independent so
// `cargo test -p text-detect-component` exercises them without
// a wasi-p2 toolchain — same discipline whisper-transcribe-component
// + trocr-recognize-component use.
pub mod config;
pub mod postprocess;
pub mod preprocess;

#[cfg(target_arch = "wasm32")]
mod component {
    wit_bindgen::generate!({
        world: "text-detect-component",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

#[cfg(target_arch = "wasm32")]
mod wasm_guest {
    extern crate alloc;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec;
    use alloc::vec::Vec;

    use crate::component::exports::tegmentum::ai::vision::{
        BoundingBox, Detection, DetectionOptions, Guest as VisionGuest, Image,
        ImageFormat as WitImageFormat, VisionError,
    };
    use crate::component::tegmentum::ai::cancel as cx;
    use crate::component::tegmentum::ai::inference as inf;

    /// Bundle name the composed inference-provider is expected
    /// to resolve.  Single-graph load (no autoregressive decoder).
    const MODEL_NAME: &str = "craft";
    /// Every single-graph bundle exposes "main" under
    /// inference-provider-ort's naming convention.
    const GRAPH_NAME: &str = "main";
    /// CRAFT ONNX input tensor name.
    const INPUT_TENSOR_NAME: &str = "input";

    pub struct Component;

    impl VisionGuest for Component {
        fn detect(
            img: Image,
            _options: Option<DetectionOptions>,
        ) -> Result<Vec<Detection>, VisionError> {
            if cx::is_cancelled() {
                return Err(VisionError::InferenceFailed(
                    "cancelled before detect".to_string(),
                ));
            }

            // 1. Load the model + read its preprocessor_config.
            let model = inf::load(MODEL_NAME).map_err(map_inference_err)?;
            let preproc_cfg = model
                .metadata("preprocessor_config.json")
                .and_then(|bytes| crate::config::parse(&bytes))
                .unwrap_or(crate::config::PreprocessorConfig::CRAFT_DEFAULT);

            // 2. Discover source dims for scale-back.
            let (source_w, source_h) = decode_dims(&img.data, img.format)?;

            // 3. Preprocess.
            let format = wit_to_preprocess_format(img.format);
            let processed = crate::preprocess::run(&img.data, format, &preproc_cfg)
                .map_err(preprocess_err_to_vision_err)?;

            // 4. Encoder invoke.
            let inputs = vec![inf::NamedTensor {
                name: INPUT_TENSOR_NAME.to_string(),
                value: inf::Tensor {
                    shape: vec![1u32, 3u32, processed.target_h, processed.target_w],
                    data: inf::TensorData::Float32(processed.pixel_values),
                },
            }];
            let outputs =
                inf::invoke(&model, GRAPH_NAME, &inputs).map_err(map_inference_err)?;

            // 5. Extract heatmaps.  CRAFT emits a single output
            //    tensor of shape [1, H/2, W/2, 2] where channel 0
            //    is the region-score map and channel 1 is the
            //    affinity-score map.  Some exports flatten
            //    differently; take the first f32 output and split
            //    it by declared shape.
            let (region, affinity, hw, hh) = split_craft_heatmaps(&outputs)?;

            // 6. Postprocess: heatmap → bboxes → scale to source.
            let hboxes = crate::postprocess::postprocess(
                &region,
                &affinity,
                hw,
                hh,
                &crate::postprocess::PostprocessConfig::CRAFT_DEFAULT,
            );

            let dets: Vec<Detection> = hboxes
                .into_iter()
                .map(|hb| {
                    let (x, y, w, h) = crate::postprocess::scale_to_source(
                        &hb,
                        processed.ratio,
                        source_w,
                        source_h,
                    );
                    Detection {
                        label: String::new(),
                        confidence: hb.score,
                        box_: BoundingBox {
                            x,
                            y,
                            width: w,
                            height: h,
                        },
                    }
                })
                .collect();
            Ok(dets)
        }
    }

    /// Locate the first float32 named-tensor output and split it
    /// into `(region, affinity, width, height)` per CRAFT's
    /// declared shape.  The output tensor is `[1, H, W, 2]` where
    /// channel 0 is region_score and channel 1 is affinity_score;
    /// we row-major deinterleave into two flat arrays of length
    /// `W * H`.
    fn split_craft_heatmaps(
        outputs: &[inf::NamedTensor],
    ) -> Result<(Vec<f32>, Vec<f32>, u32, u32), VisionError> {
        let out = outputs.first().ok_or_else(|| {
            VisionError::InferenceFailed("encoder produced no outputs".to_string())
        })?;
        let data = match &out.value.data {
            inf::TensorData::Float32(v) => v,
            _ => {
                return Err(VisionError::InferenceFailed(
                    "encoder output was not float32".to_string(),
                ))
            }
        };
        let shape = &out.value.shape;
        // Accept [1, H, W, 2] (NHWC) or [H, W, 2] (batch stripped).
        let (h, w, c) = match shape.len() {
            4 if shape[0] == 1 => (shape[1], shape[2], shape[3]),
            3 => (shape[0], shape[1], shape[2]),
            _ => {
                return Err(VisionError::InferenceFailed(format!(
                    "unexpected encoder output shape {shape:?}; expected [1, H, W, 2]"
                )))
            }
        };
        if c != 2 {
            return Err(VisionError::InferenceFailed(format!(
                "encoder output channel count {c} != 2 (expected region + affinity)"
            )));
        }
        let expected = (h as usize) * (w as usize) * (c as usize);
        if data.len() != expected {
            return Err(VisionError::InferenceFailed(format!(
                "encoder output len {} != declared {} (shape {shape:?})",
                data.len(),
                expected,
            )));
        }
        let hw = (h as usize) * (w as usize);
        let mut region = Vec::with_capacity(hw);
        let mut affinity = Vec::with_capacity(hw);
        for i in 0..hw {
            region.push(data[i * 2]);
            affinity.push(data[i * 2 + 1]);
        }
        Ok((region, affinity, w, h))
    }

    // ─── Helpers ───────────────────────────────────────────────

    fn wit_to_preprocess_format(fmt: WitImageFormat) -> crate::preprocess::ImageFormat {
        match fmt {
            WitImageFormat::Jpeg => crate::preprocess::ImageFormat::Jpeg,
            WitImageFormat::Png => crate::preprocess::ImageFormat::Png,
            WitImageFormat::Webp => crate::preprocess::ImageFormat::Webp,
        }
    }

    fn decode_dims(data: &[u8], format: WitImageFormat) -> Result<(u32, u32), VisionError> {
        use image::ImageFormat as ImgFmt;
        let img_fmt = match format {
            WitImageFormat::Jpeg => ImgFmt::Jpeg,
            WitImageFormat::Png => ImgFmt::Png,
            WitImageFormat::Webp => ImgFmt::WebP,
        };
        let cursor = std::io::Cursor::new(data);
        let mut reader = image::ImageReader::new(cursor);
        reader.set_format(img_fmt);
        reader
            .into_dimensions()
            .map_err(|e| VisionError::InvalidInput(format!("dims parse: {e}")))
    }

    fn map_inference_err(e: inf::InferenceError) -> VisionError {
        match e {
            inf::InferenceError::ModelNotFound(m) => {
                VisionError::InferenceFailed(format!("model not found: {m}"))
            }
            inf::InferenceError::UnknownGraph(m) => {
                VisionError::InferenceFailed(format!("unknown graph: {m}"))
            }
            inf::InferenceError::InvalidInput(m) => VisionError::InvalidInput(m),
            inf::InferenceError::ExecutionFailed(m) => VisionError::InferenceFailed(m),
            inf::InferenceError::Unsupported(m) => VisionError::UnsupportedFormat(m),
        }
    }

    fn preprocess_err_to_vision_err(e: crate::preprocess::PreprocessError) -> VisionError {
        use crate::preprocess::PreprocessError as PE;
        match e {
            PE::Empty | PE::ZeroDim { .. } => VisionError::InvalidInput(e.to_string()),
            PE::DecodeFailed(_) => VisionError::InvalidInput(e.to_string()),
            PE::ZeroTarget => VisionError::InferenceFailed(e.to_string()),
        }
    }
}

#[cfg(target_arch = "wasm32")]
use wasm_guest::Component;

#[cfg(target_arch = "wasm32")]
component::export!(Component with_types_in component);

// Native (non-wasm32) builds are a no-op — the crate exists as
// a workspace member so `cargo check --workspace` sees it, but
// the WIT-facing impl is wasm32-only per the guest-crate
// convention (mirror whisper-transcribe-component + friends).
#[cfg(not(target_arch = "wasm32"))]
fn _native_placeholder() {}
