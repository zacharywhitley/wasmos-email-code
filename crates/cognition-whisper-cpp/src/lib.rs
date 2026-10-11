//! whisper.cpp-backed `SpeechRecognizer`.
//!
//! # Why the `-cpp` suffix
//!
//! Whisper (the model architecture) can be run by multiple
//! inference runtimes: whisper.cpp (this crate), an
//! ONNX-exported Whisper via ort (would live in a future
//! `cognition-whisper-ort`), Apple's MLX (`cognition-whisper-mlx`),
//! etc. `cognition-audio::SpeechRecognizer` is the join
//! point that already lets those coexist; naming this crate
//! `cognition-whisper-cpp` reserves the neutral prefix for
//! peer crates if they land.
//!
//! # Feature gating
//!
//! `whisper-cpp` is behind a feature flag because the C++
//! compile is heavy (~2-3 minutes first-cut) and downstream
//! crates that only want the trait definitions or the
//! remote proxy shouldn't pay that cost. Enable with:
//!
//! ```text
//! cognition-whisper-cpp = { path = "...", features = ["whisper-cpp"] }
//! # or with Metal on macOS:
//! cognition-whisper-cpp = { path = "...", features = ["metal"] }
//! ```
//!
//! Without the feature the crate exports a
//! [`WhisperContextParams`] struct + a
//! [`WhisperRecognizer::from_file`] constructor that returns
//! `Err`. That lets consumers write generic wiring code that
//! compiles unconditionally; enabling the feature swaps in
//! the real backend.
//!
//! # Audio format
//!
//! whisper.cpp expects mono f32 samples at 16 kHz. Input
//! bytes in [`SpeechRecognizer::transcribe`] arrive as
//! PCM16 in the sample rate declared on
//! [`cognition_audio::TranscriptionOptions::content_type`]
//! (`"pcm16"` etc.). This backend expects the CALLER to
//! have already resampled to 16 kHz — realistic realtime
//! sources produce 16/24 kHz PCM; a general resampler is a
//! separate crate. When the content_type is anything other
//! than pcm16 we surface an error naming the constraint.
//!
//! # Cancel
//!
//! whisper.cpp exposes a per-decode abort callback
//! (`whisper_full_params.abort_callback`). We wire our
//! [`cognition_llm::CancelSignal`] into it so
//! `transcribe_cancellable` actually stops decode work
//! mid-inference, not just skips output-frame emission.

use cognition_audio::{
    SpeechRecognizer, TranscriptionOptions, TranscriptionResponse,
};
use cognition_llm::CancelSignal;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WhisperError {
    #[cfg(feature = "whisper-cpp")]
    #[error("whisper-rs: {0}")]
    WhisperRs(#[from] whisper_rs::WhisperError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("whisper-cpp feature is not enabled — rebuild with `--features whisper-cpp`")]
    FeatureDisabled,
    #[error("only pcm16 content type is supported (got {0:?})")]
    UnsupportedFormat(String),
}

/// Hints passed at model-load time. Placeholder until we
/// need to expose CUDA device selection, VAD-preroll, etc.
#[derive(Debug, Clone, Default)]
pub struct WhisperContextParams {}

// ─── Real backend (feature-gated) ──────────────────────────

#[cfg(feature = "whisper-cpp")]
mod real {
    use super::*;
    use std::sync::Arc;
    use whisper_rs::{
        FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters as WhContextParams,
    };

    pub struct WhisperRecognizer {
        ctx: Arc<WhisperContext>,
    }

    impl std::fmt::Debug for WhisperRecognizer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("WhisperRecognizer").finish()
        }
    }

    impl WhisperRecognizer {
        /// Load a ggml/gguf whisper model from disk.
        pub fn from_file(
            path: impl AsRef<std::path::Path>,
            _params: &WhisperContextParams,
        ) -> Result<Self, WhisperError> {
            let ctx = WhisperContext::new_with_params(
                path.as_ref().to_str().ok_or_else(|| {
                    WhisperError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "path is not valid UTF-8",
                    ))
                })?,
                WhContextParams::default(),
            )?;
            Ok(Self { ctx: Arc::new(ctx) })
        }

        fn build_params<'a>(
            options: &'a TranscriptionOptions,
        ) -> FullParams<'a, 'a> {
            let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            if let Some(lang) = options.language.as_deref() {
                p.set_language(Some(lang));
            }
            if let Some(prompt) = options.prompt.as_deref() {
                p.set_initial_prompt(prompt);
            }
            if let Some(t) = options.temperature {
                p.set_temperature(t);
            }
            p.set_translate(options.translate);
            // Suppress the built-in prints to stderr — cognition
            // logs go through its own tracing setup.
            p.set_print_progress(false);
            p.set_print_realtime(false);
            p.set_print_special(false);
            p.set_print_timestamps(false);
            p
        }

        fn transcribe_inner(
            &self,
            audio: &[u8],
            options: &TranscriptionOptions,
            cancel: Option<CancelSignal>,
        ) -> Result<TranscriptionResponse, String> {
            // Format guard — the wire pcm16 default is what
            // whisper.cpp wants after PCM16→f32 conversion.
            // A different format needs external resampling
            // (out of scope for this backend).
            if !options.content_type.is_empty()
                && !options.content_type.starts_with("pcm16")
                && !options.content_type.eq_ignore_ascii_case("audio/wav")
                && !options.content_type.eq_ignore_ascii_case("audio/pcm")
            {
                return Err(WhisperError::UnsupportedFormat(
                    options.content_type.clone(),
                )
                .to_string());
            }
            let samples = pcm16_bytes_to_f32(audio);
            let mut state = self
                .ctx
                .create_state()
                .map_err(|e| format!("whisper state: {e}"))?;
            let mut params = Self::build_params(options);

            // Cancel wiring: whisper.cpp calls the abort
            // callback between segments; return true → stop.
            if let Some(cancel_sig) = cancel {
                // The callback closure escapes into whisper.cpp
                // C++ code; box it so it lives past this stack
                // frame.
                let cancel_moved = cancel_sig.clone();
                params.set_abort_callback_safe(move || cancel_moved.is_cancelled());
            }

            state
                .full(params, &samples)
                .map_err(|e| format!("whisper full: {e}"))?;
            let n = state
                .full_n_segments()
                .map_err(|e| format!("whisper n_segments: {e}"))?;
            let mut text = String::new();
            for i in 0..n {
                let seg = state
                    .full_get_segment_text(i)
                    .map_err(|e| format!("whisper segment {i}: {e}"))?;
                text.push_str(&seg);
            }
            Ok(TranscriptionResponse { text })
        }
    }

    impl SpeechRecognizer for WhisperRecognizer {
        fn transcribe(
            &self,
            audio: &[u8],
            options: &TranscriptionOptions,
        ) -> Result<TranscriptionResponse, String> {
            self.transcribe_inner(audio, options, None)
        }
        fn transcribe_cancellable(
            &self,
            audio: &[u8],
            options: &TranscriptionOptions,
            cancel: &CancelSignal,
        ) -> Result<TranscriptionResponse, String> {
            self.transcribe_inner(audio, options, Some(cancel.clone()))
        }
    }

    /// Convert little-endian PCM16 to f32 samples in [-1.0, 1.0].
    fn pcm16_bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
        bytes
            .chunks_exact(2)
            .map(|c| {
                let i = i16::from_le_bytes([c[0], c[1]]);
                (i as f32) / (i16::MAX as f32)
            })
            .collect()
    }
}

#[cfg(feature = "whisper-cpp")]
pub use real::WhisperRecognizer;

// ─── Stub (no whisper-cpp feature) ─────────────────────────

#[cfg(not(feature = "whisper-cpp"))]
mod stub {
    use super::*;

    /// Compile-time stub. Enable `--features whisper-cpp`
    /// for the real backend.
    #[derive(Debug)]
    pub struct WhisperRecognizer;

    impl WhisperRecognizer {
        pub fn from_file(
            _path: impl AsRef<std::path::Path>,
            _params: &WhisperContextParams,
        ) -> Result<Self, WhisperError> {
            Err(WhisperError::FeatureDisabled)
        }
    }

    impl SpeechRecognizer for WhisperRecognizer {
        fn transcribe(
            &self,
            _audio: &[u8],
            _options: &TranscriptionOptions,
        ) -> Result<TranscriptionResponse, String> {
            Err("cognition-whisper-cpp compiled without whisper-cpp feature".into())
        }
    }
}

#[cfg(not(feature = "whisper-cpp"))]
pub use stub::WhisperRecognizer;
