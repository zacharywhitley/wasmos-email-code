//! `transcribe` — speech-to-text.  A.2.5 target — wired to
//! [`cognition_audio::SpeechRecognizer`].
//!
//! Caller supplies an `Arc<dyn SpeechRecognizer>` via
//! [`TranscribeBuilder::with_recognizer`]; the verb converts
//! `Audio` → WAV bytes (when the caller passes decoded PCM),
//! calls the recognizer, and returns a
//! [`cognition_audio_types::Transcript`].
//!
//! The recognizer trait is sync — the surface stays async by
//! hopping onto [`tokio::task::spawn_blocking`].

use crate::error::CognitionError;
use cognition_audio::{AudioEncoder, SpeechRecognizer, TranscriptionOptions, WavEncoder};
use cognition_audio_types::{Audio, SampleFormat, Transcript};
use std::sync::Arc;

/// Entry point.
///
/// ```no_run
/// # use std::sync::Arc;
/// # async fn run(rec: Arc<dyn cognition_audio::SpeechRecognizer>) -> Result<(), cognition::CognitionError> {
/// # let a: cognition_audio_types::Audio = todo!();
/// let t = cognition::transcribe()
///     .recognizer(rec)
///     .audio(a)
///     .model("whisper-small")
///     .language("en")
///     .run()
///     .await?;
/// # let _ = t;
/// # Ok(())
/// # }
/// ```
pub fn transcribe() -> TranscribeBuilder {
    TranscribeBuilder::default()
}

/// Builder for the transcribe verb.
#[derive(Default, Clone)]
pub struct TranscribeBuilder {
    recognizer: Option<Arc<dyn SpeechRecognizer>>,
    audio: Option<Audio>,
    audio_bytes: Option<Vec<u8>>,
    model: Option<String>,
    language: Option<String>,
    word_timestamps: Option<bool>,
    prompt: Option<String>,
    temperature: Option<f32>,
}

impl std::fmt::Debug for TranscribeBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscribeBuilder")
            .field("has_recognizer", &self.recognizer.is_some())
            .field("has_audio", &self.audio.is_some())
            .field("has_audio_bytes", &self.audio_bytes.is_some())
            .field("model", &self.model)
            .field("language", &self.language)
            .field("word_timestamps", &self.word_timestamps)
            .finish_non_exhaustive()
    }
}

impl TranscribeBuilder {
    /// The recognizer backend.  Required.
    pub fn recognizer(mut self, recognizer: Arc<dyn SpeechRecognizer>) -> Self {
        self.recognizer = Some(recognizer);
        self
    }

    /// Decoded-PCM audio input.  Encoded to WAV before it hits
    /// the recognizer.  Mutually exclusive with
    /// [`Self::audio_bytes`].
    pub fn audio(mut self, audio: Audio) -> Self {
        self.audio = Some(audio);
        self
    }

    /// Raw encoded-file audio bytes (WAV / MP3 / OGG / ...) —
    /// passed straight to the recognizer.  Mutually exclusive
    /// with [`Self::audio`].
    pub fn audio_bytes(mut self, bytes: Vec<u8>) -> Self {
        self.audio_bytes = Some(bytes);
        self
    }

    /// The transcription model name.  Required.  Passed to the
    /// recognizer as `TranscriptionOptions.model`.
    pub fn model(mut self, name: impl Into<String>) -> Self {
        self.model = Some(name.into());
        self
    }

    /// BCP-47 language hint.
    pub fn language(mut self, lang: impl Into<String>) -> Self {
        self.language = Some(lang.into());
        self
    }

    /// Include per-word timestamps in the returned transcript.
    /// Default: false.  Backends that don't support word
    /// timestamps ignore the flag; the returned [`Transcript`]'s
    /// `words` field will be empty.
    pub fn word_timestamps(mut self, on: bool) -> Self {
        self.word_timestamps = Some(on);
        self
    }

    /// Whisper-style bias prompt (`initial_prompt`).
    pub fn prompt(mut self, prompt: impl Into<String>) -> Self {
        self.prompt = Some(prompt.into());
        self
    }

    /// Decoding temperature.
    pub fn temperature(mut self, t: f32) -> Self {
        self.temperature = Some(t);
        self
    }

    /// Execute.
    pub async fn run(self) -> Result<Transcript, CognitionError> {
        let recognizer = self
            .recognizer
            .ok_or(CognitionError::MissingField { field: "recognizer" })?;
        let model = self.model.ok_or(CognitionError::MissingField { field: "model" })?;

        // Prefer explicit bytes; otherwise WAV-encode the
        // decoded PCM the caller passed via `.audio(...)`.
        let (bytes, filename, content_type) = match (self.audio_bytes, self.audio) {
            (Some(bytes), _) => (bytes, "audio.bin".to_string(), "application/octet-stream".to_string()),
            (None, Some(audio)) => {
                let (bytes, filename, ct) = encode_audio_as_wav(audio)?;
                (bytes, filename, ct)
            }
            (None, None) => {
                return Err(CognitionError::MissingField { field: "audio" });
            }
        };

        let options = TranscriptionOptions {
            model: model.clone(),
            filename,
            content_type,
            language: self.language.clone(),
            prompt: self.prompt,
            response_format: Some("json".into()),
            temperature: self.temperature,
            translate: false,
        };

        let language = self.language.unwrap_or_default();

        let response = tokio::task::spawn_blocking(move || {
            recognizer.transcribe(&bytes, &options)
        })
        .await
        .map_err(|e| CognitionError::Custom(format!("transcribe task panicked: {e}")))?
        .map_err(CognitionError::Custom)?;

        Ok(Transcript {
            text: response.text,
            words: Vec::new(),
            language,
        })
    }
}

fn encode_audio_as_wav(audio: Audio) -> Result<(Vec<u8>, String, String), CognitionError> {
    // Decode PCM samples from the raw byte payload.
    let samples: Vec<f32> = match audio.format {
        SampleFormat::F32 => {
            if audio.data.len() % 4 != 0 {
                return Err(CognitionError::Custom(
                    "audio.data.len() not a multiple of 4 for F32 format".into(),
                ));
            }
            audio
                .data
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        }
        SampleFormat::S16 => {
            if audio.data.len() % 2 != 0 {
                return Err(CognitionError::Custom(
                    "audio.data.len() not a multiple of 2 for S16 format".into(),
                ));
            }
            audio
                .data
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / i16::MAX as f32)
                .collect()
        }
        _ => {
            return Err(CognitionError::Custom(format!(
                "unsupported audio sample format: {:?}",
                audio.format
            )))
        }
    };

    let wav = WavEncoder::new()
        .encode(&samples, audio.sample_rate, audio.channels, "wav")
        .map_err(CognitionError::Custom)?;
    Ok((wav.bytes, "audio.wav".to_string(), wav.content_type))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_audio::TranscriptionResponse;

    fn sample_audio() -> Audio {
        Audio {
            sample_rate: 16_000,
            channels: 1,
            format: SampleFormat::F32,
            data: vec![0u8; 128],
        }
    }

    #[derive(Debug)]
    struct EchoRecognizer(&'static str);
    impl SpeechRecognizer for EchoRecognizer {
        fn transcribe(
            &self,
            _audio: &[u8],
            _options: &TranscriptionOptions,
        ) -> Result<TranscriptionResponse, String> {
            Ok(TranscriptionResponse {
                text: self.0.into(),
            })
        }
    }

    #[derive(Debug, Clone)]
    struct SeenCall {
        audio_len: usize,
        content_type: String,
    }

    #[derive(Debug)]
    struct RecordingRecognizer {
        seen: std::sync::Mutex<Option<SeenCall>>,
    }
    impl SpeechRecognizer for RecordingRecognizer {
        fn transcribe(
            &self,
            audio: &[u8],
            options: &TranscriptionOptions,
        ) -> Result<TranscriptionResponse, String> {
            *self.seen.lock().unwrap() = Some(SeenCall {
                audio_len: audio.len(),
                content_type: options.content_type.clone(),
            });
            Ok(TranscriptionResponse {
                text: "ok".into(),
            })
        }
    }

    #[tokio::test]
    async fn missing_recognizer_surfaces_missing_field() {
        let err = transcribe()
            .audio(sample_audio())
            .model("whisper-small")
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "recognizer" }));
    }

    #[tokio::test]
    async fn missing_model_surfaces_missing_field() {
        let err = transcribe()
            .recognizer(Arc::new(EchoRecognizer("x")))
            .audio(sample_audio())
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "model" }));
    }

    #[tokio::test]
    async fn missing_audio_surfaces_missing_field() {
        let err = transcribe()
            .recognizer(Arc::new(EchoRecognizer("x")))
            .model("whisper-small")
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, CognitionError::MissingField { field: "audio" }));
    }

    #[tokio::test]
    async fn echo_recognizer_round_trip() {
        let t = transcribe()
            .recognizer(Arc::new(EchoRecognizer("hello world")))
            .audio(sample_audio())
            .model("whisper-small")
            .language("en")
            .run()
            .await
            .unwrap();
        assert_eq!(t.text, "hello world");
        assert_eq!(t.language, "en");
        assert!(t.words.is_empty());
    }

    #[tokio::test]
    async fn audio_bytes_bypasses_wav_encoding() {
        let rec = Arc::new(RecordingRecognizer {
            seen: std::sync::Mutex::new(None),
        });
        let _ = transcribe()
            .recognizer(rec.clone())
            .audio_bytes(vec![1, 2, 3, 4, 5])
            .model("whisper-small")
            .run()
            .await
            .unwrap();
        let seen = rec.seen.lock().unwrap().take().unwrap();
        assert_eq!(seen.audio_len, 5);
        assert_eq!(seen.content_type, "application/octet-stream");
    }

    #[tokio::test]
    async fn pcm_audio_gets_wav_wrapped() {
        let rec = Arc::new(RecordingRecognizer {
            seen: std::sync::Mutex::new(None),
        });
        let _ = transcribe()
            .recognizer(rec.clone())
            .audio(sample_audio())
            .model("whisper-small")
            .run()
            .await
            .unwrap();
        let seen = rec.seen.lock().unwrap().take().unwrap();
        // 44-byte RIFF header + 128/4 * 2 (f32→i16) = 44 + 64 = 108.
        assert_eq!(seen.audio_len, 44 + 64);
        assert_eq!(seen.content_type, "audio/wav");
    }
}
