//! Audio trait seams — the pluggable interfaces cognition's
//! realtime + `/v1/audio/*` endpoints plug backends into.
//!
//! # Design
//!
//! - **Interface-only crate.** No axum, no reqwest, no ONNX
//!   runtime. Anything that can implement one of these traits
//!   — a local whisper.cpp binding, an ORT-driven Piper, a
//!   webrtc-vad wrapper, a `reqwest` proxy to OpenAI's own
//!   `/v1/audio/*` endpoints — plugs in at the caller's
//!   registration site.
//! - **"Impl is a detail."** Whether an implementation runs
//!   in-process against a local model, blocks on a subprocess,
//!   or POSTs to a remote HTTP endpoint is opaque to the
//!   caller. The trait signatures are the interface; the
//!   choice of impl is a deployment decision.
//! - **Sync core, async at the edges.** All three trait
//!   methods are sync — model inference is CPU-bound and
//!   consumers run them on `tokio::task::spawn_blocking`. The
//!   `*_cancellable` variants take a [`CancelSignal`]
//!   ([`cognition_llm::CancelSignal`]) so backends can honor
//!   mid-call cancellation the same way llama.cpp decode +
//!   whisper.cpp transcription do.
//!
//! # What lives here
//!
//! - [`SpeechRecognizer`] — STT. `/v1/audio/transcriptions`
//!   and `/v1/audio/translations` route through it; realtime
//!   `input_audio_buffer.commit` calls it via the driver.
//! - [`SpeechSynthesizer`] — TTS. `/v1/audio/speech` routes
//!   through it; realtime driver calls it to render the
//!   response text before emitting `response.audio.delta`.
//! - [`VadDetector`] + [`VadDetectorFactory`] — server-side
//!   voice-activity detection. Realtime sessions that opt
//!   into `turn_detection.type = "server_vad"` mint a fresh
//!   per-session [`VadDetector`] from the registered factory
//!   and feed every `input_audio_buffer.append` frame
//!   through it.

use cognition_llm::CancelSignal;
use serde::{Deserialize, Serialize};

// ── STT ────────────────────────────────────────────────────

/// Options passed to the STT backend, extracted from the
/// multipart request or a realtime commit event. All fields
/// optional except `model`.
#[derive(Debug, Clone)]
pub struct TranscriptionOptions {
    pub model: String,
    pub filename: String,
    pub content_type: String,
    /// ISO-639-1 language hint (`"en"`, `"fr"`, ...). Some
    /// backends use it to bias decoding.
    pub language: Option<String>,
    /// Bias-prompt (Whisper's `initial_prompt` field).
    pub prompt: Option<String>,
    /// `"json"` (default) / `"text"` / `"verbose_json"` /
    /// `"srt"` / `"vtt"`. Only `json` is guaranteed on the
    /// wire; backends that don't support a format SHOULD
    /// return `UnsupportedTask` rather than silently
    /// downgrade.
    pub response_format: Option<String>,
    pub temperature: Option<f32>,
    /// True for `/v1/audio/translations` (always to English).
    pub translate: bool,
}

/// Successful transcription / translation response. Matches
/// OpenAI's default `"json"` response_format shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptionResponse {
    pub text: String,
}

/// Speech-to-text backend. Implementers wire in whisper.cpp,
/// a remote transcription service, etc.
pub trait SpeechRecognizer: Send + Sync + std::fmt::Debug {
    fn transcribe(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
    ) -> Result<TranscriptionResponse, String>;

    /// Cancel-aware variant. Backends that support in-loop
    /// cancellation poll the signal + exit early with a
    /// targeted error string. Default delegates to
    /// [`Self::transcribe`] — the callers still short-circuit
    /// downstream frame emission when their outer cancel
    /// fires, so wasted work stays bounded to one call.
    fn transcribe_cancellable(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
        _cancel: &CancelSignal,
    ) -> Result<TranscriptionResponse, String> {
        self.transcribe(audio, options)
    }
}

// ── Audio encoding (PCM → container) ───────────────────────

/// PCM sample encoding to a container/codec. Used by TTS
/// backends to turn raw f32 samples into the client's
/// requested wire format (`"mp3"`, `"opus"`, `"flac"`, ...).
///
/// The interface is deliberately minimal — one call takes
/// PCM samples + rate + channel count + format tag, returns
/// bytes + content-type. Impls decide which format tags they
/// handle; unsupported formats return an error naming what
/// was requested vs supported.
///
/// # Impls in-tree
///
/// - [`WavEncoder`] + [`PcmEncoder`] (below) — pure Rust,
///   no deps, cover the two "self-contained" formats. Ship
///   with this crate because they're trivial.
/// - `cognition-ffmpeg-encoder::FfmpegEncoder` — subprocess
///   wrapper. Supports every format the host's ffmpeg
///   supports (mp3/opus/flac/aac/etc.).
///
/// Custom encoders (pure-Rust `mp3lame-encoder`, direct
/// `opus` binding, cloud transcoders) plug in the same
/// way — one struct implementing this trait.
pub trait AudioEncoder: Send + Sync + std::fmt::Debug {
    /// Encode PCM samples to the requested format. `format`
    /// is a short tag like `"mp3"` / `"wav"` / `"opus"`
    /// (matches [`SpeechOptions::response_format`] values).
    fn encode(
        &self,
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        format: &str,
    ) -> Result<SynthesizedAudio, String>;

    /// Format tags this encoder handles. Optional; a helper
    /// for callers building UI or negotiating capabilities.
    /// Default is empty — implementations should override
    /// when they can enumerate their supported set.
    fn supported_formats(&self) -> Vec<&'static str> {
        Vec::new()
    }
}

/// WAV (RIFF) encoder. Prepends a 44-byte header, then
/// writes 16-bit little-endian PCM samples. Handles
/// `"wav"` and the empty string (default).
#[derive(Debug, Default, Clone)]
pub struct WavEncoder;

impl WavEncoder {
    pub fn new() -> Self {
        Self
    }
}

impl AudioEncoder for WavEncoder {
    fn encode(
        &self,
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        format: &str,
    ) -> Result<SynthesizedAudio, String> {
        if !matches!(format, "wav" | "") {
            return Err(format!(
                "WavEncoder does not support format {format:?} (supports: wav)"
            ));
        }
        let mut bytes = wav_header(samples.len() as u32, sample_rate, channels, 16);
        for s in samples {
            let clipped = s.clamp(-1.0, 1.0);
            let i = (clipped * i16::MAX as f32) as i16;
            bytes.extend_from_slice(&i.to_le_bytes());
        }
        Ok(SynthesizedAudio {
            bytes,
            content_type: "audio/wav".into(),
        })
    }

    fn supported_formats(&self) -> Vec<&'static str> {
        vec!["wav"]
    }
}

/// Raw PCM encoder — 16-bit little-endian samples, no
/// header. Handles `"pcm"`.
#[derive(Debug, Default, Clone)]
pub struct PcmEncoder;

impl PcmEncoder {
    pub fn new() -> Self {
        Self
    }
}

impl AudioEncoder for PcmEncoder {
    fn encode(
        &self,
        samples: &[f32],
        _sample_rate: u32,
        _channels: u16,
        format: &str,
    ) -> Result<SynthesizedAudio, String> {
        if format != "pcm" {
            return Err(format!(
                "PcmEncoder does not support format {format:?} (supports: pcm)"
            ));
        }
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            let clipped = s.clamp(-1.0, 1.0);
            let i = (clipped * i16::MAX as f32) as i16;
            bytes.extend_from_slice(&i.to_le_bytes());
        }
        Ok(SynthesizedAudio {
            bytes,
            content_type: "audio/pcm".into(),
        })
    }

    fn supported_formats(&self) -> Vec<&'static str> {
        vec!["pcm"]
    }
}

/// Chain multiple encoders — first one whose
/// [`AudioEncoder::supported_formats`] contains the
/// requested format handles it. Enables the natural
/// "self-contained formats inline, everything else through
/// ffmpeg" pattern:
///
/// ```
/// # use cognition_audio::{ChainEncoder, WavEncoder, PcmEncoder};
/// # fn make_ffmpeg() -> WavEncoder { WavEncoder }
/// let enc = ChainEncoder::new(vec![
///     Box::new(WavEncoder::new()),
///     Box::new(PcmEncoder::new()),
///     Box::new(make_ffmpeg()), // hypothetical FfmpegEncoder
/// ]);
/// ```
///
/// The chain walks in order and delegates to the first
/// encoder that reports support; if none supports the
/// requested format, tries each anyway (so a subprocess-
/// based encoder that doesn't advertise supported_formats
/// can still handle whatever ffmpeg understands).
pub struct ChainEncoder {
    encoders: Vec<Box<dyn AudioEncoder>>,
}

impl std::fmt::Debug for ChainEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChainEncoder")
            .field("encoders", &self.encoders.len())
            .finish()
    }
}

impl ChainEncoder {
    pub fn new(encoders: Vec<Box<dyn AudioEncoder>>) -> Self {
        Self { encoders }
    }
}

impl AudioEncoder for ChainEncoder {
    fn encode(
        &self,
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        format: &str,
    ) -> Result<SynthesizedAudio, String> {
        // First pass: prefer encoders that advertise the
        // format explicitly.
        for enc in &self.encoders {
            if enc.supported_formats().contains(&format) {
                return enc.encode(samples, sample_rate, channels, format);
            }
        }
        // Fallback: try each in order (subprocess encoders
        // often don't enumerate their supported set).
        let mut last_err = String::from("no encoder in chain accepted the format");
        for enc in &self.encoders {
            match enc.encode(samples, sample_rate, channels, format) {
                Ok(out) => return Ok(out),
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    fn supported_formats(&self) -> Vec<&'static str> {
        let mut all: Vec<&'static str> = Vec::new();
        for enc in &self.encoders {
            for f in enc.supported_formats() {
                if !all.contains(&f) {
                    all.push(f);
                }
            }
        }
        all
    }
}

/// Build a minimal 44-byte WAV RIFF header. Public for
/// callers that want to construct WAV containers outside
/// the [`WavEncoder`] flow (e.g. streaming writers that
/// interleave the header with piped samples).
pub fn wav_header(
    num_samples: u32,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
) -> Vec<u8> {
    let mut header = Vec::with_capacity(44);
    let byte_rate = sample_rate * channels as u32 * (bits_per_sample as u32 / 8);
    let block_align = channels * bits_per_sample / 8;
    let data_size = num_samples * (bits_per_sample as u32 / 8) * channels as u32;
    let chunk_size = 36 + data_size;
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&chunk_size.to_le_bytes());
    header.extend_from_slice(b"WAVE");
    header.extend_from_slice(b"fmt ");
    header.extend_from_slice(&16u32.to_le_bytes()); // subchunk1 size
    header.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    header.extend_from_slice(&channels.to_le_bytes());
    header.extend_from_slice(&sample_rate.to_le_bytes());
    header.extend_from_slice(&byte_rate.to_le_bytes());
    header.extend_from_slice(&block_align.to_le_bytes());
    header.extend_from_slice(&bits_per_sample.to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&data_size.to_le_bytes());
    header
}

#[cfg(test)]
mod streaming_default_tests {
    use super::*;

    #[derive(Debug)]
    struct OneShotSynth;
    impl SpeechSynthesizer for OneShotSynth {
        fn synthesize(
            &self,
            input: &str,
            _o: &SpeechOptions,
        ) -> Result<SynthesizedAudio, String> {
            Ok(SynthesizedAudio {
                bytes: input.as_bytes().to_vec(),
                content_type: "audio/wav".into(),
            })
        }
    }

    #[test]
    fn default_streaming_impl_yields_one_chunk_with_whole_output() {
        let synth = OneShotSynth;
        let cancel = CancelSignal::new();
        let opts = SpeechOptions {
            model: "m".into(),
            voice: "v".into(),
            response_format: "wav".into(),
            speed: 1.0,
        };
        let mut chunks: Vec<SynthesizedAudio> = Vec::new();
        synth
            .synthesize_streaming("hello", &opts, &cancel, &mut |c| {
                chunks.push(c);
                Ok(())
            })
            .unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].bytes, b"hello");
    }

    #[test]
    fn default_streaming_impl_propagates_callback_error() {
        let synth = OneShotSynth;
        let cancel = CancelSignal::new();
        let opts = SpeechOptions {
            model: "m".into(),
            voice: "v".into(),
            response_format: "wav".into(),
            speed: 1.0,
        };
        let err = synth
            .synthesize_streaming("hello", &opts, &cancel, &mut |_| {
                Err("client stopped".into())
            })
            .unwrap_err();
        assert!(err.contains("client stopped"));
    }
}

#[cfg(test)]
mod encoder_tests {
    use super::*;

    #[test]
    fn wav_encoder_produces_riff_header_plus_samples() {
        let samples = vec![0.0f32, 0.5, -0.5, 1.0, -1.0];
        let out = WavEncoder::new().encode(&samples, 22050, 1, "wav").unwrap();
        assert_eq!(out.content_type, "audio/wav");
        assert_eq!(&out.bytes[0..4], b"RIFF");
        assert_eq!(out.bytes.len(), 44 + samples.len() * 2);
    }

    #[test]
    fn wav_encoder_rejects_non_wav_format() {
        let err = WavEncoder::new().encode(&[], 22050, 1, "mp3").unwrap_err();
        assert!(err.contains("mp3"));
    }

    #[test]
    fn pcm_encoder_writes_raw_samples_no_header() {
        let samples = vec![0.0f32, 0.5, -0.5];
        let out = PcmEncoder::new().encode(&samples, 22050, 1, "pcm").unwrap();
        assert_eq!(out.content_type, "audio/pcm");
        assert_eq!(out.bytes.len(), samples.len() * 2);
    }

    #[test]
    fn chain_encoder_routes_to_explicit_support() {
        let chain = ChainEncoder::new(vec![
            Box::new(WavEncoder::new()),
            Box::new(PcmEncoder::new()),
        ]);
        let wav = chain.encode(&[0.0], 22050, 1, "wav").unwrap();
        assert_eq!(wav.content_type, "audio/wav");
        let pcm = chain.encode(&[0.0], 22050, 1, "pcm").unwrap();
        assert_eq!(pcm.content_type, "audio/pcm");
    }

    #[test]
    fn chain_encoder_errors_when_no_encoder_handles_format() {
        let chain = ChainEncoder::new(vec![
            Box::new(WavEncoder::new()),
            Box::new(PcmEncoder::new()),
        ]);
        let err = chain.encode(&[0.0], 22050, 1, "mp3").unwrap_err();
        assert!(err.contains("mp3") || err.contains("no encoder"));
    }

    #[test]
    fn chain_encoder_enumerates_union_of_supported_formats() {
        let chain = ChainEncoder::new(vec![
            Box::new(WavEncoder::new()),
            Box::new(PcmEncoder::new()),
        ]);
        let mut fmts = chain.supported_formats();
        fmts.sort();
        assert_eq!(fmts, vec!["pcm", "wav"]);
    }
}

// ── TTS ────────────────────────────────────────────────────

/// Options passed to the TTS backend.
#[derive(Debug, Clone)]
pub struct SpeechOptions {
    pub model: String,
    pub voice: String,
    /// Wire format (`"mp3"`, `"wav"`, `"opus"`, `"aac"`,
    /// `"flac"`, `"pcm"`). Defaults to `"mp3"`.
    pub response_format: String,
    pub speed: f32,
}

/// TTS output — bytes + their MIME type. Kept simple; the
/// backend decides both.
#[derive(Debug, Clone)]
pub struct SynthesizedAudio {
    pub bytes: Vec<u8>,
    pub content_type: String,
}

/// Text-to-speech backend.
pub trait SpeechSynthesizer: Send + Sync + std::fmt::Debug {
    fn synthesize(&self, input: &str, options: &SpeechOptions) -> Result<SynthesizedAudio, String>;

    /// Cancel-aware variant. Same-shape pattern as
    /// [`SpeechRecognizer::transcribe_cancellable`].
    fn synthesize_cancellable(
        &self,
        input: &str,
        options: &SpeechOptions,
        _cancel: &CancelSignal,
    ) -> Result<SynthesizedAudio, String> {
        self.synthesize(input, options)
    }

    /// Progressive synthesis — emit chunks via callback as
    /// they become available rather than returning the whole
    /// utterance at once. Enables the realtime driver to
    /// stream `response.audio.delta` frames: first sentence
    /// plays while later sentences are still synthesizing.
    ///
    /// # Chunk shape
    ///
    /// Chunks are **raw PCM** (`SynthesizedAudio.content_type
    /// == "audio/pcm"`). Container formats (WAV, MP3, OPUS,
    /// FLAC, AAC) don't concatenate cleanly across
    /// independent encode() calls — each carries its own
    /// header + framing. Callers that need a container
    /// re-encode from the concatenated PCM at the end, or
    /// use the one-shot [`Self::synthesize`] path.
    ///
    /// # Callback contract
    ///
    /// `on_chunk(chunk)` returns:
    /// - `Ok(())` — keep going
    /// - `Err(msg)` — stop; error propagates up as the
    ///   overall return
    ///
    /// The callback is invoked with each PCM chunk in
    /// synthesis order. Backends that don't natively chunk
    /// call `on_chunk` once with the whole utterance's PCM.
    ///
    /// # Cancel
    ///
    /// Backends polling `cancel` between chunks stop early
    /// and return `Ok(())` without emitting more. Chunks
    /// already emitted stay valid.
    ///
    /// # Default impl
    ///
    /// Calls [`Self::synthesize_cancellable`] once, converts
    /// the result to raw PCM if it isn't already, and passes
    /// the whole utterance to `on_chunk`. Backends with
    /// natural segment boundaries (Piper per-sentence,
    /// progressive vocoders) override to yield progressively.
    fn synthesize_streaming(
        &self,
        input: &str,
        options: &SpeechOptions,
        cancel: &CancelSignal,
        on_chunk: &mut dyn FnMut(SynthesizedAudio) -> Result<(), String>,
    ) -> Result<(), String> {
        let audio = self.synthesize_cancellable(input, options, cancel)?;
        on_chunk(audio)
    }
}

// ── VAD ────────────────────────────────────────────────────

/// One append-frame's worth of VAD state transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadDecision {
    /// Speech started on this frame — the realtime driver
    /// emits `input_audio_buffer.speech_started`.
    SpeechStarted,
    /// Speech is ongoing (or absent throughout the frame).
    /// No wire event.
    Continue,
    /// Speech ended on this frame — the realtime driver
    /// emits `input_audio_buffer.speech_stopped` +
    /// `.committed` + auto-commits the buffer.
    SpeechEnded,
}

/// Per-session VAD configuration. All fields advisory —
/// detectors ignore knobs they don't consume.
///
/// Note: remote VAD is impractical because per-frame HTTP
/// latency would dominate. Both shipped VAD backends
/// (`cognition-silero-vad`, `cognition-webrtc-vad`) are
/// local; the trait is designed for that shape.
#[derive(Debug, Clone)]
pub struct VadConfig {
    /// Sample rate implied by `session.input_audio_format`.
    pub sample_rate_hz: u32,
    /// Detection sensitivity 0.0–1.0.
    pub threshold: Option<f32>,
    /// Prefix of audio (in ms) to include BEFORE detected
    /// speech-start.
    pub prefix_padding_ms: Option<u32>,
    /// Contiguous silence (in ms) after last detected speech
    /// that triggers SpeechEnded.
    pub silence_duration_ms: Option<u32>,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: 24_000,
            threshold: None,
            prefix_padding_ms: None,
            silence_duration_ms: None,
        }
    }
}

/// Server-side voice-activity detector. Per-session
/// instance; detectors carry per-stream state.
pub trait VadDetector: Send + Sync + std::fmt::Debug {
    fn analyze(&mut self, frame: &[u8]) -> VadDecision;
}

/// Factory that mints per-session detectors. Each new
/// realtime connection that opts into server VAD gets its
/// own detector via [`Self::new_detector`] with a fresh
/// [`VadConfig`].
pub trait VadDetectorFactory: Send + Sync + std::fmt::Debug {
    fn new_detector(&self, config: &VadConfig) -> Box<dyn VadDetector>;
}

/// Closure adapter for [`VadDetectorFactory`].
pub struct VadFactoryFn<F: Send + Sync + Fn(&VadConfig) -> Box<dyn VadDetector>> {
    f: F,
}

impl<F: Send + Sync + Fn(&VadConfig) -> Box<dyn VadDetector>> VadFactoryFn<F> {
    pub fn new(f: F) -> Self {
        Self { f }
    }
}

impl<F: Send + Sync + Fn(&VadConfig) -> Box<dyn VadDetector>> std::fmt::Debug for VadFactoryFn<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VadFactoryFn").finish()
    }
}

impl<F: Send + Sync + Fn(&VadConfig) -> Box<dyn VadDetector>> VadDetectorFactory
    for VadFactoryFn<F>
{
    fn new_detector(&self, config: &VadConfig) -> Box<dyn VadDetector> {
        (self.f)(config)
    }
}
