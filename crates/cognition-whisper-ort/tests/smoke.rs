//! Opt-in smoke test — loads a real optimum-exported Whisper
//! model and exercises the encoder path (the honest scope of
//! this scaffold). Decoder loop lands in a follow-on.
//!
//! To run:
//! ```text
//! # Export a whisper model with HuggingFace optimum:
//! #   pip install optimum[exporters]
//! #   optimum-cli export onnx --model openai/whisper-tiny.en whisper-tiny.en/
//! COGNITION_WHISPER_ORT_MODEL_DIR=whisper-tiny.en/ \
//!   cargo test -p cognition-whisper-ort -- --ignored
//! ```

use cognition_audio::{SpeechRecognizer, TranscriptionOptions};
use cognition_whisper_ort::WhisperOrtRecognizer;

#[test]
#[ignore]
fn load_model_and_run_encoder_end_to_end() {
    let dir = std::env::var("COGNITION_WHISPER_ORT_MODEL_DIR")
        .expect("set COGNITION_WHISPER_ORT_MODEL_DIR to an optimum-exported whisper dir");
    let rec = WhisperOrtRecognizer::from_dir(&dir).expect("load whisper-ort");
    assert_eq!(rec.sampling_rate(), 16_000);
    // 1 second of silence — the encoder pipeline should
    // accept it (post-padding to 30 s).
    let samples: Vec<f32> = vec![0.0; 16_000];
    let mel = rec.log_mel_spectrogram(&samples);
    // Whisper canonical: 80 mel bins × 3000 frames.
    assert_eq!(mel.dim(), (80, 3000));
    let hidden = rec.encode(&mel).expect("encoder pass");
    // Encoder output for whisper-tiny/base/small/medium/large
    // all produce [1, 1500, hidden_size]. hidden_size varies
    // per model — just assert we got something back.
    assert!(!hidden.is_empty(), "encoder output must not be empty");
}

#[test]
#[ignore]
fn transcribe_silence_returns_short_or_empty_string() {
    // Full end-to-end through the decoder loop. Silence
    // typically produces empty text or a filler like
    // "[BLANK_AUDIO]" — assert only that we got A response
    // without erroring, and that the text is bounded (the
    // model isn't hallucinating something long from silence).
    let dir = std::env::var("COGNITION_WHISPER_ORT_MODEL_DIR")
        .expect("set COGNITION_WHISPER_ORT_MODEL_DIR to an optimum-exported whisper dir");
    let rec = WhisperOrtRecognizer::from_dir(&dir).expect("load whisper-ort");
    let bytes = vec![0u8; 16_000 * 2]; // 1 s PCM16 silence
    let out = rec
        .transcribe(
            &bytes,
            &TranscriptionOptions {
                model: "whisper-ort".into(),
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
    assert!(
        out.text.len() < 100,
        "silence produced surprisingly long text: {:?}",
        out.text
    );
}
