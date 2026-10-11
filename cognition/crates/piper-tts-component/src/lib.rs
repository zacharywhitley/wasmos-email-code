//! Piper TTS as a wasi-p2 component. Exports
//! `tegmentum:ai/speech`; imports `tegmentum:ai/phonemize`
//! (for text→IPA) and `tegmentum:ai/inference` (for the
//! Piper VITS ONNX voice).
//!
//! Under `wac plug` composition (see
//! `scripts/compose-piper-tts.sh`), the phonemizer +
//! inference-provider imports get satisfied and the
//! composed artifact ships with only `wasi:*` +
//! `host:onnx-runtime` (or equivalent) at its boundary.
//! Native `cognition-openai-server` then hosts THAT
//! composed artifact via one wasmtime embedder — no
//! per-seam host bridge crates needed.
//!
//! # Implementation status
//!
//! **Scaffold** (this commit). The Guest impl below wires
//! the phonemizer + inference imports correctly and the
//! composition-side pieces work end-to-end, but the actual
//! VITS pipeline (phoneme→id lookup, encoder + decoder
//! tensor calls, audio postprocessing / edge fade / chunk
//! stitching) still needs to be ported from
//! `crates/cognition-piper/src/lib.rs`. That port is
//! substantial (~500 lines of TTS-specific pipeline
//! code) — this scaffold provides the wasm-first plumbing
//! so the port is a body-fill, not a whole-crate design
//! task.
//!
//! Pattern mirrors `crates/inflect-component/` — the M4/M5
//! TTS component that pioneered the ONNX+phonemizer
//! semantic-component shape. The main design difference:
//! Piper's VITS is a single graph (`main`) vs Inflect's
//! encoder+decoder split.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "piper-tts-component",
        path: "wit",
        generate_all,
    });
}

pub mod config;
pub mod phonemes;
pub mod tensors;
pub mod text;

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::speech::{
    Audio, Guest as SpeechGuest, SpeechError, SynthesisOptions,
};
use bindings::tegmentum::ai::cancel as cx;
use bindings::tegmentum::ai::inference as inf;
use bindings::tegmentum::ai::phonemize as ph;

use crate::config::VoiceConfig;

/// Default semantic model name the composed artifact resolves
/// via its inference provider when no per-request voice is
/// supplied. The provider maps this to a concrete `.onnx`
/// bundle + sidecar `config.json` — for the demo lane, the
/// inference-provider-ort compose plug binds it to an embedded
/// voice fixture.
///
/// SynthesisOptions.voice overrides this per request; callers
/// hitting a multi-voice compose can pick the bundle name at
/// call time. Callers that don't supply .voice get this default,
/// which matches the fixture at
/// cognition-models/piper-voice/{model.onnx,config.json}.
const DEFAULT_VOICE_MODEL_NAME: &str = "piper-voice";

/// Default espeak-ng voice code passed to the phonemize import
/// when SynthesisOptions.language is absent. English (US) matches
/// the vendored en_US-lessac-medium fixture. A per-request
/// options.language overrides.
const DEFAULT_VOICE_LANG_CODE: &str = "en-us";

struct Component;

/// The per-sentence samples produced by one synthesize pass, plus
/// the sample-rate they were rendered at (VoiceConfig.audio.
/// sample_rate). Used by both `synthesize` (concat + wrap) and
/// `synthesize_chunks` (wrap each) — the underlying work is
/// identical.
struct SentenceChunks {
    sample_rate: u32,
    chunks: Vec<Vec<f32>>,
}

/// Run the whole pipeline (load → parse config → per-sentence
/// phonemize/tensor/invoke) and return one Vec<f32> per non-empty
/// sentence. Cancel is polled BEFORE each sentence; a fired cancel
/// short-circuits the loop and returns whatever was rendered so
/// far. This is the ONE place the wasi-p2 imports are wired — the
/// two exported verbs differ only in how they package the result.
fn run_pipeline(
    text: &str,
    options: Option<SynthesisOptions>,
) -> Result<SentenceChunks, SpeechError> {
    if text.trim().is_empty() {
        return Err(SpeechError::InvalidInput(
            "piper-tts-component: empty text".into(),
        ));
    }

    // Per-request voice + language pulled from options; fall back
    // to the DEFAULT_* constants when absent. Empty strings are
    // treated as absent (some callers pass "" for "no override").
    let voice_name: String = options
        .as_ref()
        .and_then(|o| o.voice.as_ref())
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_VOICE_MODEL_NAME.to_string());
    let lang_code: String = options
        .as_ref()
        .and_then(|o| o.language.as_ref())
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_VOICE_LANG_CODE.to_string());

    let model = inf::load(&voice_name).map_err(map_inference_err)?;

    let cfg_bytes = model.metadata("config.json").ok_or_else(|| {
        SpeechError::InferenceFailed(
            "piper-tts-component: voice bundle has no config.json metadata"
                .into(),
        )
    })?;
    let cfg = VoiceConfig::from_json_bytes(&cfg_bytes).map_err(|e| {
        SpeechError::InferenceFailed(format!("piper voice config: {e}"))
    })?;

    let speed = options.as_ref().and_then(|o| o.speed);
    let scales = cfg.inference.scales_with_speed(speed);

    let graphs = model.graphs();
    if graphs.is_empty() {
        return Err(SpeechError::InferenceFailed(
            "piper-tts-component: voice bundle exposes zero graphs"
                .into(),
        ));
    }
    let graph_name: &str = if graphs.iter().any(|g| g == "main") {
        "main"
    } else {
        &graphs[0]
    };

    let sentences = text::split_sentences(text);
    let mut chunks: Vec<Vec<f32>> = Vec::new();
    for sentence in sentences.iter() {
        if sentence.is_empty() {
            continue;
        }
        if cx::is_cancelled() {
            break;
        }
        let phonemes = ph::phonemize(sentence, &lang_code)
            .map_err(map_phonemize_err)?;
        let ids = phonemes::phonemes_to_ids(&phonemes, &cfg.phoneme_id_map)
            .map_err(|e| SpeechError::InferenceFailed(e.to_string()))?;
        // Guard against the rare all-unknown-phonemes case (BOS +
        // PAD + EOS only). Piper produces near-silent output for
        // that; skipping avoids wasted graph passes.
        if ids.len() <= 3 {
            continue;
        }
        let inputs = tensors::build_vits_inputs(&ids, scales);
        let outputs = inf::invoke(&model, graph_name, &inputs)
            .map_err(map_inference_err)?;
        let samples = tensors::unpack_audio_output(outputs)
            .map_err(|e| SpeechError::InferenceFailed(e.to_string()))?;
        chunks.push(samples);
    }

    Ok(SentenceChunks {
        sample_rate: cfg.audio.sample_rate,
        chunks,
    })
}

impl SpeechGuest for Component {
    fn synthesize(
        text: String,
        options: Option<SynthesisOptions>,
    ) -> Result<Audio, SpeechError> {
        let result = run_pipeline(&text, options)?;
        let total: usize = result.chunks.iter().map(|c| c.len()).sum();
        let mut samples: Vec<f32> = Vec::with_capacity(total);
        for chunk in result.chunks {
            samples.extend(chunk);
        }
        Ok(Audio {
            sample_rate: result.sample_rate,
            channels: 1,
            samples,
        })
    }

    fn synthesize_chunks(
        text: String,
        options: Option<SynthesisOptions>,
    ) -> Result<Vec<Audio>, SpeechError> {
        let result = run_pipeline(&text, options)?;
        Ok(result
            .chunks
            .into_iter()
            .map(|samples| Audio {
                sample_rate: result.sample_rate,
                channels: 1,
                samples,
            })
            .collect())
    }
}

fn map_phonemize_err(e: ph::PhonemizeError) -> SpeechError {
    match e {
        ph::PhonemizeError::InvalidInput(m) => {
            SpeechError::InvalidInput(format!("phonemize invalid-input: {m}"))
        }
        ph::PhonemizeError::Unsupported(m) => {
            SpeechError::Unsupported(format!("phonemize unsupported: {m}"))
        }
        ph::PhonemizeError::BackendFailed(m) => {
            SpeechError::InferenceFailed(format!("phonemize backend-failed: {m}"))
        }
    }
}

fn map_inference_err(e: inf::InferenceError) -> SpeechError {
    match e {
        inf::InferenceError::ModelNotFound(m) => {
            SpeechError::InferenceFailed(format!("inference model-not-found: {m}"))
        }
        inf::InferenceError::UnknownGraph(m) => {
            SpeechError::InferenceFailed(format!("inference unknown-graph: {m}"))
        }
        inf::InferenceError::InvalidInput(m) => {
            SpeechError::InvalidInput(format!("inference invalid-input: {m}"))
        }
        inf::InferenceError::ExecutionFailed(m) => {
            SpeechError::InferenceFailed(format!("inference execution-failed: {m}"))
        }
        inf::InferenceError::Unsupported(m) => {
            SpeechError::Unsupported(format!("inference unsupported: {m}"))
        }
    }
}


#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);
