//! Smoke test for the whisper.cpp backend. Opt-in via env
//! var so CI without a model file skips cleanly.

use cognition_audio::{SpeechRecognizer, TranscriptionOptions};
use cognition_whisper_cpp::{WhisperContextParams, WhisperRecognizer};

/// Requires `--features whisper-cpp` and
/// COGNITION_WHISPER_MODEL pointing at a
/// ggml-*.bin whisper model (grab from
/// https://huggingface.co/ggerganov/whisper.cpp). Run:
///   cargo test -p cognition-whisper-cpp --features whisper-cpp -- --ignored
#[test]
#[ignore]
#[cfg(feature = "whisper-cpp")]
fn transcribe_pcm16_silence_returns_empty_or_short() {
    let model = std::env::var("COGNITION_WHISPER_MODEL")
        .expect("set COGNITION_WHISPER_MODEL to ggml-*.bin path");
    let rec = WhisperRecognizer::from_file(&model, &WhisperContextParams::default())
        .expect("load whisper");
    // 1 second of PCM16 silence at 16 kHz = 32000 bytes.
    let silence = vec![0u8; 16_000 * 2];
    let out = rec
        .transcribe(
            &silence,
            &TranscriptionOptions {
                model: "whisper".into(),
                filename: "silence.pcm".into(),
                content_type: "pcm16".into(),
                language: Some("en".into()),
                prompt: None,
                response_format: None,
                temperature: None,
                translate: false,
            },
        )
        .expect("transcribe");
    // Silence usually produces empty or a filler token like
    // "[BLANK_AUDIO]" — accept anything short as pass.
    assert!(
        out.text.len() < 50,
        "silence produced surprisingly long text: {:?}",
        out.text
    );
}

#[test]
#[cfg(not(feature = "whisper-cpp"))]
fn stub_returns_feature_disabled_error() {
    // Without the feature, from_file should return a clean
    // FeatureDisabled error instead of panicking or silently
    // producing nonsense.
    let err = WhisperRecognizer::from_file("nonexistent", &WhisperContextParams::default())
        .expect_err("stub must reject construction");
    let msg = format!("{err}");
    assert!(msg.contains("feature") && msg.contains("whisper-cpp"));
}
