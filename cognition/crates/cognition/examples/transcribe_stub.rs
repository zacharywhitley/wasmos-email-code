//! End-to-end example — `cognition::transcribe()` driving a
//! stub `SpeechRecognizer` implementation.
//!
//! Demonstrates the transcribe verb without needing whisper.cpp
//! bytes.  Run:
//!
//!     cargo run --example transcribe_stub -p cognition

use cognition::transcribe;
use cognition_audio::{SpeechRecognizer, TranscriptionOptions, TranscriptionResponse};
use cognition_audio_types::{Audio, SampleFormat};
use std::sync::Arc;

/// Stub recognizer — pretends to transcribe by echoing the
/// model name + a fixed phrase.  A real caller drops in whisper
/// / a cloud STT / their own backend here.
#[derive(Debug, Default)]
struct StubRecognizer;

impl SpeechRecognizer for StubRecognizer {
    fn transcribe(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
    ) -> Result<TranscriptionResponse, String> {
        Ok(TranscriptionResponse {
            text: format!(
                "[stub {model} on {n} bytes of {ct}] hello world",
                model = options.model,
                n = audio.len(),
                ct = options.content_type
            ),
        })
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Fake 128 zeroed f32 samples at 16 kHz mono — enough for
    // the WAV encoder to produce a valid header.
    let audio = Audio {
        sample_rate: 16_000,
        channels: 1,
        format: SampleFormat::F32,
        data: vec![0u8; 128],
    };

    let transcript = transcribe()
        .recognizer(Arc::new(StubRecognizer))
        .audio(audio)
        .model("whisper-small")
        .language("en")
        .run()
        .await?;

    println!("language: {}", transcript.language);
    println!("text: {}", transcript.text);
    Ok(())
}
