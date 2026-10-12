// Whistle (Cactus Compute) ASR semantic guest.
// Exports `tegmentum:ai/whistle` + `tegmentum:ai/transcribe` and
// imports `host:needle-runtime/runtime` directly — Needle's `.cact`
// engine is a complete transcription pipeline, so the generic
// `tegmentum:ai/inference` indirection would just be noise.
//
// Model bundle is loaded from a well-known preopened path
// (`/models/whistle/whistle.cact`); the host embedder stages that
// path via the artifact-service or a plain wasi:filesystem preopen.
//
// See docs/whistle-integration-plan-2026-10-09.md for the
// architecture, and crates/cognition-decision-guest for the sibling
// shape (imports host:llama-runtime directly).

// Native-host builds (cargo test on macOS/Linux) only need the rlib;
// wit-bindgen output references wasm-only extern symbols which the
// native linker can't satisfy.  Gate the entire component body on
// `wasm` family so native gets an empty rlib and wasm32-wasip* gets
// the real component.  Same pattern as `litert-runtime-component`.
#[cfg(target_family = "wasm")]
mod component {
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "whistle-asr",
        path: "../../wit",
        generate_all,
    });
}

#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::transcribe::{
    Guest as TranscribeGuest, TranscribeError, TranscribeOptions,
    Transcription as TranscribeTranscription,
};
use bindings::exports::tegmentum::ai::whistle::{
    Guest as WhistleGuest, LanguageHint, TranscribeOptions as WhistleOptions,
    Transcription as WhistleTranscription, WhistleError, WordSpan,
};
use bindings::host::cactus_engine::runtime::{
    self as cactus, Failure as CactusFailure, Model,
    TranscribeOptions as CactusTranscribeOptions,
};
use bindings::tegmentum::ai::speech::Audio;

struct Component;

const BUNDLE_PATH: &str = "/models/whistle/whistle.cact";

fn language_code(hint: Option<LanguageHint>) -> &'static str {
    match hint {
        None | Some(LanguageHint::Auto) => "",
        Some(LanguageHint::En) => "en",
        Some(LanguageHint::De) => "de",
        Some(LanguageHint::Fr) => "fr",
        Some(LanguageHint::Es) => "es",
        Some(LanguageHint::It) => "it",
        Some(LanguageHint::Nl) => "nl",
        Some(LanguageHint::Pl) => "pl",
    }
}

fn parse_lang(code: &str) -> Option<LanguageHint> {
    match code {
        "en" => Some(LanguageHint::En),
        "de" => Some(LanguageHint::De),
        "fr" => Some(LanguageHint::Fr),
        "es" => Some(LanguageHint::Es),
        "it" => Some(LanguageHint::It),
        "nl" => Some(LanguageHint::Nl),
        "pl" => Some(LanguageHint::Pl),
        "" => None,
        _ => None,
    }
}

fn load_bundle() -> Result<Model, String> {
    Model::load_from_path(BUNDLE_PATH).map_err(cactus_err_display)
}

fn cactus_err_display(e: CactusFailure) -> String {
    match e {
        CactusFailure::UnknownFormat(s) => format!("unknown-format: {s}"),
        CactusFailure::TypeMismatch(s) => format!("type-mismatch: {s}"),
        CactusFailure::ExecutionFailed(s) => format!("execution-failed: {s}"),
        CactusFailure::InvalidInput(s) => format!("invalid-input: {s}"),
    }
}

fn validate_audio(audio: &Audio) -> Result<Vec<f32>, String> {
    if audio.samples.is_empty() {
        return Err("audio is empty".into());
    }
    if audio.sample_rate != 16000 {
        return Err(format!(
            "whistle expects 16 kHz audio; got {} Hz",
            audio.sample_rate
        ));
    }
    if audio.channels != 1 {
        return Err(format!(
            "whistle expects mono audio; got {} channels",
            audio.channels
        ));
    }
    Ok(audio.samples.clone())
}

fn run_transcribe(
    audio: &Audio,
    language: &str,
    keywords: Vec<String>,
    word_timestamps: bool,
    audio_depth: u8,
) -> Result<cactus::Transcription, String> {
    let pcm = validate_audio(audio)?;
    let model = load_bundle()?;
    let opts = CactusTranscribeOptions {
        language: language.to_string(),
        keywords,
        word_timestamps,
        audio_depth,
    };
    model.transcribe(&pcm, &opts).map_err(cactus_err_display)
}

// --------------------------------------------------------------------
// tegmentum:ai/whistle
// --------------------------------------------------------------------

impl WhistleGuest for Component {
    fn transcribe(
        input: Audio,
        options: Option<WhistleOptions>,
    ) -> Result<WhistleTranscription, WhistleError> {
        let (language, keywords, word_timestamps, audio_depth) = options
            .map(|o| {
                (
                    language_code(o.language),
                    o.keywords.unwrap_or_default(),
                    o.word_timestamps.unwrap_or(false),
                    o.audio_depth.unwrap_or(0),
                )
            })
            .unwrap_or(("", Vec::new(), false, 0));

        let result = run_transcribe(&input, language, keywords, word_timestamps, audio_depth)
            .map_err(|e| map_wh_error(&e))?;
        Ok(WhistleTranscription {
            text: result.text,
            detected_language: result.language,
            words: result
                .words
                .into_iter()
                .map(|w| WordSpan {
                    text: w.text,
                    start_ms: w.start_ms,
                    end_ms: w.end_ms,
                    probability: w.probability,
                })
                .collect(),
            time_to_first_token_ms: result.time_to_first_token_ms,
            decoder_tokens_per_second: result.decoder_tokens_per_second,
        })
    }

    fn embed_speech(input: Audio) -> Result<Vec<f32>, WhistleError> {
        let pcm = validate_audio(&input).map_err(WhistleError::InvalidInput)?;
        let model = load_bundle().map_err(WhistleError::InferenceFailed)?;
        model
            .embed_audio(&pcm)
            .map_err(|e| WhistleError::InferenceFailed(cactus_err_display(e)))
    }
}

// --------------------------------------------------------------------
// tegmentum:ai/transcribe (plain surface)
// --------------------------------------------------------------------

impl TranscribeGuest for Component {
    fn transcribe(
        input: Audio,
        options: Option<TranscribeOptions>,
    ) -> Result<TranscribeTranscription, TranscribeError> {
        let language = options
            .as_ref()
            .and_then(|o| o.language.as_deref())
            .map(|c| language_code(parse_lang(c)))
            .unwrap_or("");
        let translate = options.as_ref().map(|o| o.translate).unwrap_or(false);
        if translate {
            // Whistle doesn't ship a translation head; same shape as
            // Whisper's "translate: true" against a transcribe-only
            // backend.
            return Err(TranscribeError::Unsupported(
                "whistle has no translation head".into(),
            ));
        }
        let result = run_transcribe(&input, language, Vec::new(), false, 0)
            .map_err(|e| map_tr_error(&e))?;
        Ok(TranscribeTranscription { text: result.text })
    }
}

fn map_wh_error(e: &str) -> WhistleError {
    if e.starts_with("audio is empty")
        || e.starts_with("whistle expects")
        || e.starts_with("invalid-input")
    {
        WhistleError::InvalidInput(e.to_string())
    } else if e.starts_with("unknown-format") || e.starts_with("type-mismatch") {
        WhistleError::Unsupported(e.to_string())
    } else {
        WhistleError::InferenceFailed(e.to_string())
    }
}

fn map_tr_error(e: &str) -> TranscribeError {
    if e.starts_with("audio is empty")
        || e.starts_with("whistle expects")
        || e.starts_with("invalid-input")
    {
        TranscribeError::InvalidInput(e.to_string())
    } else if e.starts_with("unknown-format") || e.starts_with("type-mismatch") {
        TranscribeError::Unsupported(e.to_string())
    } else {
        TranscribeError::InferenceFailed(e.to_string())
    }
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
} // mod component
