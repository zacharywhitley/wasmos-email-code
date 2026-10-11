//! trocr-recognize-component — VED-transformer OCR guest.
//!
//! # Status: live (slice 2 wiring)
//!
//! End-to-end pipeline shipped:
//!
//!   1. Decode image bytes → RGB HWC → resize → normalize → CHW
//!      per `preprocessor_config.json` (module `preprocess`).
//!   2. `inf::load("trocr-encoder")` + `inf::invoke("main",
//!      pixel_values=...)` → `encoder_hidden_states` (fixed
//!      for the rest of the pipeline).
//!   3. `inf::load("trocr-decoder")` + greedy autoregressive
//!      loop (module `decoder`) that reruns the decoder per
//!      generated token, argmax → next, stop on EOS or
//!      `generation_config.json`'s `max_length`.
//!   4. Detokenize via `tegmentum:tokenizer/tokenizer` — one
//!      BPE-shaped call across the composed stringcheese seam.
//!
//! Same two-graph shape whisper-transcribe-component uses; TrOCR
//! / Donut / Nougat all present the same encoder + decoder
//! signature on their ONNX exports.  The `preprocess`, `config`,
//! `generation`, and `decoder` modules are pure-Rust +
//! target-independent so `cargo test -p trocr-recognize-component`
//! exercises them without a wasi-p2 toolchain.

// Pure-Rust modules the wasm-boundary Guest impl calls.  Kept
// target-independent so `cargo test -p trocr-recognize-component`
// exercises them without a wasi-p2 toolchain — same discipline
// whisper-transcribe-component uses for `mel` + `prefix`.
pub mod config;
pub mod generation;
pub mod preprocess;

// Iterative greedy-decoder loop — shared with whisper via
// `cognition-greedy-decoder`.  Consumed as `decoder` so existing
// `crate::decoder::*` references keep resolving unchanged.
pub use cognition_greedy_decoder as decoder;

// wit-bindgen 0.44 macro pattern — matches every other guest
// crate in the workspace (whisper-transcribe-component,
// embed-e5-component, detect-component, etc.).
#[cfg(target_arch = "wasm32")]
mod component {
    wit_bindgen::generate!({
        world: "trocr-recognize-component",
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

    // Unified detection surface.  OCR is object detection where
    // `Detection.label` carries the recognized text.  This guest
    // returns exactly one detection (whole-image bbox) since it
    // operates on a pre-cropped region; a pipeline component
    // composed atop this one adds the per-region text-detection
    // stage.  The deprecated `tegmentum:ai/ocr` and
    // `tegmentum:ai/read` interfaces this crate used to export
    // were retired 2026-09-24 alongside the composed-host runner's
    // migration.
    use crate::component::exports::tegmentum::ai::vision::{
        BoundingBox as VisionBoundingBox, Detection as VisionDetection,
        DetectionOptions as VisionDetectionOptions, Guest as VisionGuest,
        Image as VisionImage, ImageFormat as VisionImageFormat, VisionError,
    };
    // Same-shape sibling interface — see wit/text-recognize.wit
    // for the rationale.  Same underlying types via bindgen's
    // `use vision.{...}` aliasing; this guest exports the
    // interface as a thin delegate to `VisionGuest::detect`.
    use crate::component::exports::tegmentum::ai::text_recognize::Guest as TextRecognizeGuest;
    use crate::component::tegmentum::ai::cancel as cx;
    use crate::component::tegmentum::ai::inference as inf;
    // Resource-based tokenizer-source: guest builds a
    // `TokenizerHandle` from tokenizer.json bytes read across the
    // inference metadata seam, then calls `handle.decode(&ids)`.
    // Same shape embed-component uses.
    use crate::component::tegmentum::tokenizer::tokenizer_source as tk;
    use crate::component::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

    /// Model-bundle names the composed inference-provider is
    /// expected to resolve.  Two bundles matches whisper's
    /// convention — configs live on the encoder bundle.
    const ENCODER_MODEL_NAME: &str = "trocr-encoder";
    const DECODER_MODEL_NAME: &str = "trocr-decoder";

    /// The graph name every single-graph bundle exposes under
    /// inference-provider-ort's naming convention.  Aliased to
    /// "default" server-side; both aliases work.
    const GRAPH_NAME: &str = "main";

    /// The decoder input names TrOCR / Donut / Nougat all declare
    /// on their ONNX exports.  Fixed for the family.
    const INPUT_IDS: &str = "input_ids";
    const ENCODER_HIDDEN_STATES: &str = "encoder_hidden_states";
    /// The encoder input name.  TrOCR uses "pixel_values"; every
    /// VisionEncoderDecoderModel export shares this convention.
    const PIXEL_VALUES: &str = "pixel_values";

    pub struct Component;

    /// Universal detect verb.  TrOCR operates on a pre-cropped
    /// text region, so it returns exactly one detection whose
    /// bounding box covers the whole input image and whose label
    /// is the recognized text.  Confidence is a placeholder 1.0
    /// — VED-transformer decoders don't emit per-token confidence
    /// and post-hoc calibration is out of scope.  A downstream
    /// `ocr-pipeline-component` composes this guest with a
    /// text-region detector to produce a `Vec<Detection>` across
    /// a full page.
    impl VisionGuest for Component {
        fn detect(
            img: VisionImage,
            _options: Option<VisionDetectionOptions>,
        ) -> Result<Vec<VisionDetection>, VisionError> {
            let (source_w, source_h) = decode_dims(&img.data, img.format)?;
            let text = run_pipeline(&img)?;
            Ok(vec![VisionDetection {
                label: text,
                confidence: 1.0,
                box_: VisionBoundingBox {
                    x: 0.0,
                    y: 0.0,
                    width: source_w as f32,
                    height: source_h as f32,
                },
            }])
        }
    }

    /// Delegate to `VisionGuest::detect` — same semantics.  See
    /// wit/text-recognize.wit for why this second-name export
    /// exists (composition-time role disambiguation).
    impl TextRecognizeGuest for Component {
        fn recognize(
            img: VisionImage,
            options: Option<VisionDetectionOptions>,
        ) -> Result<Vec<VisionDetection>, VisionError> {
            <Component as VisionGuest>::detect(img, options)
        }
    }

    /// Read the source-image dimensions off the encoded bytes'
    /// header without decoding the full pixel buffer.  The
    /// vision `bounding-box` is pixel-space per its docstring,
    /// so we need `(w, h)` to fill in the "whole-image" box.
    /// A full re-decode is one JPEG/PNG header parse ahead of
    /// the pipeline's own decode; ~microseconds.
    fn decode_dims(
        data: &[u8],
        format: VisionImageFormat,
    ) -> Result<(u32, u32), VisionError> {
        use image::ImageFormat as ImgFmt;
        let img_fmt = match format {
            VisionImageFormat::Jpeg => ImgFmt::Jpeg,
            VisionImageFormat::Png => ImgFmt::Png,
            VisionImageFormat::Webp => ImgFmt::WebP,
        };
        let cursor = std::io::Cursor::new(data);
        let mut reader = image::ImageReader::new(cursor);
        reader.set_format(img_fmt);
        reader
            .into_dimensions()
            .map_err(|e| VisionError::InvalidInput(format!("dims parse: {e}")))
    }

    /// End-to-end pipeline: preprocess → encoder pass → greedy
    /// decode → detokenize.  The only entry point since the
    /// migration to `tegmentum:ai/vision`.
    fn run_pipeline(img: &VisionImage) -> Result<String, VisionError> {
        if cx::is_cancelled() {
            return Err(VisionError::InferenceFailed(
                "cancelled before decode".to_string(),
            ));
        }

        // 1. Load both bundles + read configs off the encoder
        //    bundle's metadata.  Two separate loads mirror the
        //    whisper convention.
        let encoder = inf::load(ENCODER_MODEL_NAME).map_err(map_inference_err)?;
        let decoder = inf::load(DECODER_MODEL_NAME).map_err(map_inference_err)?;

        let preproc_cfg = encoder
            .metadata("preprocessor_config.json")
            .and_then(|bytes| crate::config::parse(&bytes))
            .unwrap_or(crate::config::PreprocessorConfig::TROCR_DEFAULT);
        let gen_cfg = encoder
            .metadata("generation_config.json")
            .and_then(|bytes| crate::generation::parse(&bytes))
            .unwrap_or(crate::generation::GenerationConfig::TROCR_DEFAULT);

        // Tokenizer.json lives on the encoder bundle's metadata;
        // build a TokenizerHandle up-front so we don't pay the
        // BPE-tree parse cost inside the decode step.
        let tokenizer_bytes = encoder.metadata("tokenizer.json").ok_or_else(|| {
            VisionError::InferenceFailed(
                "encoder bundle missing tokenizer.json metadata".to_string(),
            )
        })?;
        let tokenizer_json = core::str::from_utf8(&tokenizer_bytes).map_err(|e| {
            VisionError::InferenceFailed(format!("tokenizer.json is not UTF-8: {e}"))
        })?;
        let tokenizer = TokenizerHandle::from_json(&tokenizer_json.to_string())
            .map_err(map_tokenizer_err)?;

        // 2. Preprocess: decode → resize → normalize → CHW.
        let format = vision_format_to_preprocess(img.format);
        let processed = crate::preprocess::run(&img.data, format, &preproc_cfg)
            .map_err(preprocess_err_to_vision_err)?;

        // 3. Encoder pass.  TrOCR / Donut / Nougat: input is
        //    pixel_values `[1, 3, H, W]` f32; output is
        //    encoder_hidden_states `[1, N, D]` f32 where N is the
        //    patch-token count and D is the encoder's hidden
        //    size.  Both are fixed per model — we recover the
        //    payload flat and let the decoder shape reference the
        //    result tensor's declared shape.
        let inputs = vec![inf::NamedTensor {
            name: PIXEL_VALUES.to_string(),
            value: inf::Tensor {
                shape: vec![1u32, 3u32, processed.height, processed.width],
                data: inf::TensorData::Float32(processed.pixel_values),
            },
        }];
        let outputs =
            inf::invoke(&encoder, GRAPH_NAME, &inputs).map_err(map_inference_err)?;
        let enc_out = pick_output(&outputs, "last_hidden_state").ok_or_else(|| {
            VisionError::InferenceFailed("encoder produced no outputs".to_string())
        })?;
        let (encoder_hidden, encoder_shape) = match &enc_out.value.data {
            inf::TensorData::Float32(v) => (v.clone(), enc_out.value.shape.clone()),
            _ => {
                return Err(VisionError::InferenceFailed(
                    "encoder output was not float32".to_string(),
                ));
            }
        };
        // encoder_hidden shape: [1, N, D].  Cache N and D so the
        // decoder step can rebuild the tensor each iteration.
        let (enc_n, enc_d) = if encoder_shape.len() == 3 {
            (encoder_shape[1], encoder_shape[2])
        } else {
            return Err(VisionError::InferenceFailed(format!(
                "encoder output rank {} (expected 3)",
                encoder_shape.len()
            )));
        };

        // 4. Greedy decode.  Reruns the decoder per generated
        //    token; cancel is polled between steps.
        let prefix: [i64; 1] = [gen_cfg.decoder_start_token_id];
        let step = |input_ids: &[i64]| -> Result<
            crate::decoder::DecoderStepOutput,
            crate::decoder::DecodeError,
        > {
            decoder_step(&decoder, &encoder_hidden, enc_n, enc_d, input_ids)
        };
        struct CxProbe;
        impl crate::decoder::CancelProbe for CxProbe {
            fn is_cancelled(&self) -> bool {
                cx::is_cancelled()
            }
        }
        let tokens = crate::decoder::greedy_decode(
            &prefix,
            gen_cfg.eos_token_id,
            gen_cfg.max_length,
            step,
            &CxProbe,
        )
        .map_err(|e| VisionError::InferenceFailed(e.to_string()))?;

        // 5. Detokenize: skip the seed BOS + the trailing EOS if
        //    present.  The stringcheese tokenizer-provider handles
        //    special-token stripping for anything mid-sequence
        //    (matches whisper's shape).
        let generated: Vec<tk::TokenId> = tokens
            .iter()
            .skip(prefix.len())
            .filter(|&&t| t >= 0 && t != gen_cfg.eos_token_id)
            .map(|&t| t as tk::TokenId)
            .collect();
        let text = tokenizer.decode(&generated).map_err(map_tokenizer_err)?;
        Ok(text.trim().to_string())
    }

    // ─── Helpers ───────────────────────────────────────────────

    /// Translate the vision-side `image-format` enum to the
    /// preprocess-module's local `ImageFormat`.  Vision covers
    /// only raster (jpeg/png/webp); no unsupported arms today.
    /// Total function.
    fn vision_format_to_preprocess(
        fmt: VisionImageFormat,
    ) -> crate::preprocess::ImageFormat {
        match fmt {
            VisionImageFormat::Jpeg => crate::preprocess::ImageFormat::Jpeg,
            VisionImageFormat::Png => crate::preprocess::ImageFormat::Png,
            VisionImageFormat::Webp => crate::preprocess::ImageFormat::Webp,
        }
    }

    /// One decoder step: pack `input_ids` + the (fixed after
    /// encode) encoder_hidden state into a NamedTensor pair,
    /// invoke the decoder, return the last-position logits.
    fn decoder_step(
        model: &inf::Model,
        encoder_hidden: &[f32],
        enc_n: u32,
        enc_d: u32,
        input_ids: &[i64],
    ) -> Result<crate::decoder::DecoderStepOutput, crate::decoder::DecodeError> {
        let seq_len = input_ids.len();
        let inputs = vec![
            inf::NamedTensor {
                name: INPUT_IDS.to_string(),
                value: inf::Tensor {
                    shape: vec![1u32, seq_len as u32],
                    data: inf::TensorData::Int64(input_ids.to_vec()),
                },
            },
            inf::NamedTensor {
                name: ENCODER_HIDDEN_STATES.to_string(),
                value: inf::Tensor {
                    shape: vec![1u32, enc_n, enc_d],
                    data: inf::TensorData::Float32(encoder_hidden.to_vec()),
                },
            },
        ];
        let outputs = inf::invoke(model, GRAPH_NAME, &inputs)
            .map_err(|e| crate::decoder::DecodeError::Callback(format!("{e:?}")))?;
        let logits_tensor = pick_output(&outputs, "logits").ok_or_else(|| {
            crate::decoder::DecodeError::Callback("decoder produced no outputs".to_string())
        })?;
        let logits = match &logits_tensor.value.data {
            inf::TensorData::Float32(v) => v.clone(),
            _ => {
                return Err(crate::decoder::DecodeError::Callback(
                    "decoder output was not float32".to_string(),
                ))
            }
        };
        // logits shape: [batch=1, seq_len, vocab_size].
        let vocab_size = *logits_tensor.value.shape.last().ok_or_else(|| {
            crate::decoder::DecodeError::Callback("decoder logits shape empty".to_string())
        })? as usize;
        Ok(crate::decoder::DecoderStepOutput {
            logits,
            vocab_size,
        })
    }

    /// Locate an output tensor by name, falling back to the sole
    /// tensor when the graph doesn't use the expected key.
    /// Mirrors whisper-transcribe-component's `pick_output`.
    fn pick_output<'a>(
        outputs: &'a [inf::NamedTensor],
        preferred_name: &str,
    ) -> Option<&'a inf::NamedTensor> {
        outputs
            .iter()
            .find(|t| t.name == preferred_name)
            .or_else(|| outputs.first())
    }

    fn map_inference_err(e: inf::InferenceError) -> VisionError {
        match e {
            inf::InferenceError::ModelNotFound(m) => {
                VisionError::InferenceFailed(format!("model-not-loaded: {m}"))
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

    fn map_tokenizer_err(e: tk::TokenizerError) -> VisionError {
        use tk::TokenizerError as TE;
        match e {
            TE::InvalidUtf8 => VisionError::InferenceFailed(
                "detokenize: decoder output not valid UTF-8".to_string(),
            ),
            TE::UnknownToken(s) => {
                VisionError::InferenceFailed(format!("detokenize: unknown token {s}"))
            }
            TE::DisallowedSpecialToken(s) => {
                VisionError::InferenceFailed(format!("detokenize: disallowed token {s}"))
            }
            TE::VocabularyMismatch => VisionError::InferenceFailed(
                "detokenize: tokenizer vocab/merges inconsistent".to_string(),
            ),
            TE::Other(s) => VisionError::InferenceFailed(format!("detokenize: {s}")),
        }
    }
}

#[cfg(target_arch = "wasm32")]
use wasm_guest::Component;

#[cfg(target_arch = "wasm32")]
component::export!(Component with_types_in component);

// Native (non-wasm32) builds skip the WIT-facing impls — pure-Rust
// modules cover the testable logic.  Same discipline
// whisper-transcribe-component uses.
#[cfg(not(target_arch = "wasm32"))]
fn _native_placeholder() {}
