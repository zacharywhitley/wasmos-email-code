//! Whisper (whisper-ort) transcribe as a wasi-p2 component.
//! Exports `tegmentum:ai/transcribe`; imports
//! `tegmentum:ai/inference` (for the encoder + decoder ONNX
//! sessions) + `tegmentum:ai/cancel` (mid-decode abort).
//!
//! Under `wac plug` composition (see
//! `scripts/compose-whisper-ort.sh`), the inference-provider
//! import gets satisfied and the composed artifact ships with
//! only `wasi:*` + `host:onnx-runtime` at its boundary.
//! `crates/whisper-composed-host/` then hosts THAT composed
//! artifact via one wasmtime + wasmos-runtime embedder.
//!
//! # Implementation status
//!
//! **Scaffold (slice 2 of task #785).** The Guest impl below
//! wires the transcribe seam correctly and the composition-
//! side pieces work end-to-end: `wac plug
//! whisper_transcribe_component.wasm --plug
//! inference_provider_ort.wasm -o dist/whisper-ort.wasm`
//! validates via `wasm-tools component wit`.  The actual
//! pipeline (log-mel spectrogram → encoder pass → iterative
//! greedy-decoder loop → detokenize) still needs to be ported
//! from `crates/cognition-whisper-ort/src/lib.rs` (~750 lines
//! of transcribe-specific pipeline).  Slice 3 fills that in.
//!
//! Pattern mirrors `crates/piper-tts-component/` — same shape,
//! smaller inference surface (Whisper's encoder + decoder are
//! two graph names on `host:onnx-runtime`; Piper's VITS is a
//! single graph).  Big design difference: Whisper is an
//! iterative decoder (one token at a time, up to ~450 steps
//! for 30 seconds of audio), so the cancel-between-steps loop
//! carries real user-visible latency benefit.

// Pure-Rust ports from cognition-whisper-ort — see the docstrings
// on each for the port narrative + which native code they came
// from.  Kept decoupled from the wasm-boundary Guest impl below
// so they're testable natively (task #786 slice 3a — the actual
// WIT wiring is slice 3b).
// The greedy-decoder loop lives in the shared crate now
// (`cognition-greedy-decoder`); the `decoder` alias here preserves
// every existing `crate::decoder::*` reference in this file
// without touching call sites.
pub use cognition_greedy_decoder as decoder;
pub mod mel;
pub mod prefix;

// wit-bindgen'd bindings + the Guest impl only make sense on the
// wasm32-wasip2 target — native builds can't resolve the exported
// `tegmentum:ai/transcribe` component symbols and would fail to
// link.  Gating here lets `cargo test -p whisper-transcribe-component`
// exercise the pure-Rust decoder + prefix modules on the host
// without a wasi-p2 toolchain.
#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "whisper-transcribe-component",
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
use bindings::exports::tegmentum::ai::transcribe::{
    Audio, Guest as TranscribeGuest, TranscribeError, TranscribeOptions, Transcription,
};
// Referenced from the Guest impl below solely so wit-bindgen
// keeps the corresponding WIT imports on the component's
// public surface — without a live reference, dead-code
// elimination strips the extern and `wac plug` can't find an
// import to satisfy, breaking composition.  Slice 3's real
// implementation exercises both these modules for their
// intended purpose (inf → model load + graph invoke;
// cx → cancel probe between decoder-loop steps).
#[cfg(target_arch = "wasm32")]
#[allow(unused_imports)]
use bindings::tegmentum::ai::cancel as cx;
#[cfg(target_arch = "wasm32")]
#[allow(unused_imports)]
use bindings::tegmentum::ai::inference as inf;
// Resource-based tokenizer-source: guest builds a `TokenizerHandle`
// from `tokenizer.json` bytes on the encoder-bundle metadata seam
// then calls `handle.decode(&ids)`.  Same shape trocr uses.  Retires
// the baked-pack `tokenizer` interface whose embedded vocab silently
// drifted vs the .en/multilingual exporter (see the
// `whisper_tokenizer_vocab_mismatch` memory 2026-09-25).
#[cfg(target_arch = "wasm32")]
#[allow(unused_imports)]
use bindings::tegmentum::tokenizer::tokenizer_source as tk;
#[cfg(target_arch = "wasm32")]
#[allow(unused_imports)]
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

#[cfg(target_arch = "wasm32")]
struct Component;

/// Provider-side model bundle names the composed inference
/// provider is expected to resolve.  Convention documented in
/// docs/whisper-model-bundle.md (TBD as part of #791
/// integration): the whisper bundle exposes two models
/// registered under these names, each with a single "main"
/// graph, plus the two config JSON blobs as metadata on the
/// encoder bundle.
///
/// A future revision could switch to a single "whisper"
/// bundle exposing both graphs — that saves one inf::load
/// per call but requires the provider to know about the
/// two-graph convention.  Two separate bundles keeps the
/// provider agnostic.
#[cfg(target_arch = "wasm32")]
const ENCODER_MODEL_NAME: &str = "whisper-encoder";
#[cfg(target_arch = "wasm32")]
const DECODER_MODEL_NAME: &str = "whisper-decoder";

/// Encoder hidden-state sequence length for a 30-second
/// chunk at whisper's 50 Hz encoder stride.  Every canonical
/// whisper-* export emits `[1, 1500, hidden_size]` from the
/// encoder.  We use this to recover hidden_size from the
/// flat logits vec (encoder's output tensor shape is
/// authoritative when present, but many providers return
/// only the flat data — divide-through works for the
/// canonical case).
#[cfg(target_arch = "wasm32")]
const ENCODER_SEQ_LEN: usize = 1500;

#[cfg(target_arch = "wasm32")]
impl TranscribeGuest for Component {
    fn transcribe(
        input: Audio,
        options: Option<TranscribeOptions>,
    ) -> Result<Transcription, TranscribeError> {
        // Early-out on pre-decode cancel so long-buffered
        // requests can be aborted before the encoder pass.
        if cx::is_cancelled() {
            return Err(TranscribeError::Unsupported(
                "cancelled before decode".to_string(),
            ));
        }

        // 1. Load models + configs.  Two separate bundles;
        //    configs live on the encoder bundle.
        let encoder = inf::load(ENCODER_MODEL_NAME).map_err(map_inference_err)?;
        let decoder = inf::load(DECODER_MODEL_NAME).map_err(map_inference_err)?;

        let preprocessor = load_preprocessor_config(&encoder)?;
        let generation = load_generation_config(&encoder)?;

        // Tokenizer.json lives on the encoder bundle's metadata;
        // build a TokenizerHandle up-front so we don't pay the
        // BPE-tree parse cost inside the decode step.  Bundle-at-
        // runtime replaces the previous compose-time bake — the
        // vocab now always matches the model shipped alongside it,
        // and swapping .en vs multilingual is a bundle-file change,
        // not a rebuild of the composed artifact.
        let tokenizer_bytes = encoder.metadata("tokenizer.json").ok_or_else(|| {
            TranscribeError::InferenceFailed(
                "whisper bundle missing tokenizer.json metadata".to_string(),
            )
        })?;
        let tokenizer_json = core::str::from_utf8(&tokenizer_bytes).map_err(|e| {
            TranscribeError::InferenceFailed(alloc::format!(
                "tokenizer.json is not UTF-8: {e}"
            ))
        })?;
        let tokenizer = TokenizerHandle::from_json(&tokenizer_json.to_string())
            .map_err(map_tokenizer_err)?;

        // 2. Log-mel spectrogram.  The wasi audio record
        //    already carries f32 samples; skip the PCM16
        //    conversion path native uses.
        let mel_filters = crate::mel::build_mel_filterbank(
            preprocessor.feature_size,
            preprocessor.n_fft,
            preprocessor.sampling_rate as f32,
        );
        let mel = crate::mel::compute_log_mel(&input.samples, &preprocessor, &mel_filters);

        // 3. Encoder pass.  Whisper encoder input:
        //      name: "input_features"
        //      dtype: float32
        //      shape: [1, feature_size, n_frames]
        let encoder_hidden = encode(&encoder, &mel)?;

        // 4. Build decoder prefix from generation config +
        //    caller options.
        let prefix_opts = crate::prefix::TranscribeOptions {
            language: options.as_ref().and_then(|o| o.language.clone()),
            translate: options.as_ref().map(|o| o.translate).unwrap_or(false),
        };
        let prefix = crate::prefix::build_decoder_prefix(&generation, &prefix_opts)
            .map_err(|e| TranscribeError::InferenceFailed(e.to_string()))?;

        // 5. Greedy decode.  The step callback runs the decoder
        //    graph per token; cancel is polled between steps.
        let eos = generation.eos_token_id.unwrap_or(50257);
        let max_len: usize = generation
            .max_length
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(448);
        let hidden_size = encoder_hidden_size(&encoder_hidden)?;
        let step = |input_ids: &[i64]| -> Result<crate::decoder::DecoderStepOutput, crate::decoder::DecodeError> {
            decoder_step(&decoder, &encoder_hidden, hidden_size, input_ids)
        };
        struct CxProbe;
        impl crate::decoder::CancelProbe for CxProbe {
            fn is_cancelled(&self) -> bool {
                cx::is_cancelled()
            }
        }
        let tokens = crate::decoder::greedy_decode(&prefix, eos, max_len, step, &CxProbe)
            .map_err(|e| TranscribeError::InferenceFailed(e.to_string()))?;

        // 6. Trim the prompt prefix + detokenize through the
        //    runtime tokenizer handle.  Trimming happens BEFORE the
        //    WIT call so the decoder doesn't emit special tokens
        //    (SOT/LANG/TASK/EOT) that would render as `<|xxx|>`
        //    markers in the output.  Special-token stripping
        //    beyond that is the stringcheese provider's job —
        //    `decode` returns clean text per its contract.
        let generated: Vec<tk::TokenId> = tokens
            .iter()
            .skip(prefix.len())
            .filter(|&&t| t >= 0)
            .map(|&t| t as tk::TokenId)
            .collect();
        let text = tokenizer.decode(&generated)
            .map_err(map_tokenizer_err)?;
        Ok(Transcription {
            text: text.trim().into(),
        })
    }
}

// ─── Helpers ───────────────────────────────────────────────

#[cfg(target_arch = "wasm32")]
fn map_inference_err(e: inf::InferenceError) -> TranscribeError {
    match e {
        inf::InferenceError::ModelNotFound(m) => TranscribeError::InferenceFailed(alloc::format!(
            "whisper: model bundle not found: {m}"
        )),
        inf::InferenceError::UnknownGraph(m) => {
            TranscribeError::InferenceFailed(alloc::format!("whisper: unknown graph: {m}"))
        }
        inf::InferenceError::InvalidInput(m) => TranscribeError::InvalidInput(m),
        inf::InferenceError::ExecutionFailed(m) => TranscribeError::InferenceFailed(m),
        inf::InferenceError::Unsupported(m) => TranscribeError::Unsupported(m),
    }
}

#[cfg(target_arch = "wasm32")]
fn load_preprocessor_config(
    model: &inf::Model,
) -> Result<crate::mel::PreprocessorConfig, TranscribeError> {
    let bytes = model.metadata("preprocessor_config.json").ok_or_else(|| {
        TranscribeError::InferenceFailed(
            "whisper bundle missing preprocessor_config.json metadata".into(),
        )
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| TranscribeError::InferenceFailed(alloc::format!("preprocessor_config.json: {e}")))
}

#[cfg(target_arch = "wasm32")]
fn load_generation_config(
    model: &inf::Model,
) -> Result<crate::prefix::GenerationConfig, TranscribeError> {
    let bytes = model.metadata("generation_config.json").ok_or_else(|| {
        TranscribeError::InferenceFailed(
            "whisper bundle missing generation_config.json metadata".into(),
        )
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| TranscribeError::InferenceFailed(alloc::format!("generation_config.json: {e}")))
}

/// Run the encoder graph.  Returns the flat hidden-state
/// tensor; shape recovery happens at the caller so the
/// decoder-step closure can capture it once.
#[cfg(target_arch = "wasm32")]
fn encode(model: &inf::Model, mel: &crate::mel::LogMel) -> Result<Vec<f32>, TranscribeError> {
    let inputs = alloc::vec![inf::NamedTensor {
        name: "input_features".into(),
        value: inf::Tensor {
            shape: alloc::vec![1u32, mel.n_mels as u32, mel.n_frames as u32],
            data: inf::TensorData::Float32(mel.data.clone()),
        },
    }];
    let outputs = inf::invoke(model, "main", &inputs).map_err(map_inference_err)?;
    let hidden_tensor = pick_output(&outputs, "last_hidden_state").ok_or_else(|| {
        TranscribeError::InferenceFailed("whisper encoder produced no outputs".into())
    })?;
    match &hidden_tensor.value.data {
        inf::TensorData::Float32(v) => Ok(v.clone()),
        _ => Err(TranscribeError::InferenceFailed(
            "whisper encoder output was not float32".into(),
        )),
    }
}

/// Derive hidden_size from a flat `[batch=1, seq_len=1500,
/// hidden_size]` encoder output.  Divide-through works for
/// every canonical whisper-* export.  If a future variant
/// changes seq_len, this needs the schema route via
/// `model.schema("main")` instead.
#[cfg(target_arch = "wasm32")]
fn encoder_hidden_size(flat: &[f32]) -> Result<usize, TranscribeError> {
    if flat.len() % ENCODER_SEQ_LEN != 0 {
        return Err(TranscribeError::InferenceFailed(alloc::format!(
            "encoder output {} elements not divisible by seq_len {}",
            flat.len(),
            ENCODER_SEQ_LEN
        )));
    }
    Ok(flat.len() / ENCODER_SEQ_LEN)
}

/// Run one decoder step against the current `input_ids` +
/// the (encoder-hidden-state, hidden_size).  Returns
/// (flat logits, vocab_size) shaped so `decoder::greedy_decode`
/// can argmax the last position without re-shaping.
#[cfg(target_arch = "wasm32")]
fn decoder_step(
    model: &inf::Model,
    encoder_hidden: &[f32],
    hidden_size: usize,
    input_ids: &[i64],
) -> Result<crate::decoder::DecoderStepOutput, crate::decoder::DecodeError> {
    let seq_len = input_ids.len();
    let inputs = alloc::vec![
        inf::NamedTensor {
            name: "input_ids".into(),
            value: inf::Tensor {
                shape: alloc::vec![1u32, seq_len as u32],
                data: inf::TensorData::Int64(input_ids.to_vec()),
            },
        },
        inf::NamedTensor {
            name: "encoder_hidden_states".into(),
            value: inf::Tensor {
                shape: alloc::vec![1u32, ENCODER_SEQ_LEN as u32, hidden_size as u32],
                data: inf::TensorData::Float32(encoder_hidden.to_vec()),
            },
        },
    ];
    let outputs = inf::invoke(model, "main", &inputs)
        .map_err(|e| crate::decoder::DecodeError::Callback(alloc::format!("{e:?}")))?;
    let logits_tensor = pick_output(&outputs, "logits").ok_or_else(|| {
        crate::decoder::DecodeError::Callback("whisper decoder produced no outputs".into())
    })?;
    let logits = match &logits_tensor.value.data {
        inf::TensorData::Float32(v) => v.clone(),
        _ => {
            return Err(crate::decoder::DecodeError::Callback(
                "whisper decoder output was not float32".into(),
            ))
        }
    };
    // logits shape: [batch=1, seq_len, vocab_size].
    // vocab_size = last dim of the returned shape.
    let vocab_size = *logits_tensor
        .value
        .shape
        .last()
        .ok_or_else(|| crate::decoder::DecodeError::Callback("decoder logits shape empty".into()))?
        as usize;
    Ok(crate::decoder::DecoderStepOutput {
        logits,
        vocab_size,
    })
}

/// Locate an output tensor by name, falling back to the sole
/// tensor when the graph doesn't use the expected key name.
/// Mirrors piper's `unpack_audio_output` discipline.
#[cfg(target_arch = "wasm32")]
fn pick_output<'a>(
    outputs: &'a [inf::NamedTensor],
    preferred_name: &str,
) -> Option<&'a inf::NamedTensor> {
    outputs
        .iter()
        .find(|t| t.name == preferred_name)
        .or_else(|| outputs.first())
}

/// Map stringcheese tokenizer errors to the transcribe seam's
/// error variants.  Invalid UTF-8 / unknown-token / disallowed
/// / malformed all become InferenceFailed because they indicate
/// a bad tokenizer provider or a token ID the vocab doesn't
/// cover; a caller can't recover by re-sending a different
/// audio input.
#[cfg(target_arch = "wasm32")]
fn map_tokenizer_err(e: tk::TokenizerError) -> TranscribeError {
    match e {
        tk::TokenizerError::InvalidUtf8 => TranscribeError::InferenceFailed(
            "whisper detokenize: decoder output is not valid UTF-8".into(),
        ),
        tk::TokenizerError::UnknownToken(s) => TranscribeError::InferenceFailed(
            alloc::format!("whisper detokenize: unknown token {s:?}"),
        ),
        tk::TokenizerError::DisallowedSpecialToken(s) => TranscribeError::InferenceFailed(
            alloc::format!("whisper detokenize: disallowed special token {s:?}"),
        ),
        tk::TokenizerError::VocabularyMismatch => TranscribeError::InferenceFailed(
            "whisper detokenize: tokenizer vocab/merges internally inconsistent".into(),
        ),
        tk::TokenizerError::Other(s) => TranscribeError::InferenceFailed(
            alloc::format!("whisper detokenize: {s}"),
        ),
    }
}

// Bring `alloc` + `ToString` in scope for the wasm-gated helpers
// above without polluting native builds.  `String` no longer
// referenced directly since the decoder module moved out; kept
// the `alloc`/`ToString`/`Vec` imports the remaining wasm helpers
// still need.
#[cfg(target_arch = "wasm32")]
extern crate alloc;
#[cfg(target_arch = "wasm32")]
use alloc::string::ToString;
#[cfg(target_arch = "wasm32")]
use alloc::vec::Vec;

#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);
