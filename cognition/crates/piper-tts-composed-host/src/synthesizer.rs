//! `cognition-audio::SpeechSynthesizer` adapter over the composed
//! Piper artifact. Lets `cognition-openai-server`'s
//! `with_speech_synthesizer(Arc<dyn SpeechSynthesizer>)` slot host
//! the wasm-first Piper pipeline alongside (or in place of) the
//! native `cognition-piper::PiperSynthesizer`.
//!
//! # Lifecycle
//!
//! `ComposedPiperSynthesizer::new(component_wasm, model_dir)` sanity
//! checks that both paths exist and compiles the composed wasm
//! into a cached [`crate::PiperPre`] (shared across calls). Each
//! `synthesize()` call builds a fresh `SelectedSyncInstance` + a
//! fresh WASI ctx + a fresh cancel-probe slot so request state is
//! independent.
//!
//! The pre-migration persistent-Instance env var
//! (`PIPER_COMPOSED_PERSISTENT_INSTANCE=1`) is honored only through
//! the `should_invalidate_for_voice` predicate — the current
//! abstraction surface does not expose a reusable `SyncInstance`,
//! so the opt-in cache is a no-op after the ADR-0029 migration.
//! Measured gain from the pre-migration cache was per-call ~10-30ms
//! on top of the dominant guest-side ORT session load; the
//! persistent-Instance follow-on (task #794) can be revived once
//! `SelectedSyncInstance` grows the required reuse API.
//!
//! # Output-format support
//!
//! - `"wav"` and `"pcm"` — inline. WAV wraps the composed
//!   pipeline's f32 samples with a 16-bit little-endian RIFF
//!   header; PCM returns the raw i16-quantised samples with the
//!   same clamp the WAV writer uses.
//! - anything else — routes through
//!   `cognition_ffmpeg_encoder::FfmpegEncoder`, which shells out to
//!   the system `ffmpeg` binary for mp3 / opus / flac / aac / ogg.

use std::path::PathBuf;
use std::sync::Arc;

use byteorder::{LittleEndian, WriteBytesExt};
use cognition_audio::{SpeechOptions, SpeechSynthesizer, SynthesizedAudio};
use cognition_llm::CancelSignal;

use crate::{
    invoke_synthesize_chunks_pre, invoke_synthesize_pre, make_pre, PiperPre, SynthesizeRequest,
    SynthesizeResult,
};

/// Task #794 prerequisite: identify what needs to invalidate a
/// cached session across synth calls.
///
/// Voice selection lives inside the request (piper-tts-component
/// reads `voice` off `SynthesisOptions` and passes it to
/// `inf::load(voice_name)`). If the SECOND call names a different
/// voice than the FIRST, the guest calls `inf::load` with a new
/// name — the provider materializes a new ORT session, which
/// nullifies the "persistent ORT session" win the persistent-
/// Instance work targets.
///
/// Preserved as a pub predicate post-migration so callers that
/// shimmed around the old cache logic still typecheck.
pub fn should_invalidate_for_voice(
    cached_voice: Option<&str>,
    incoming_voice: Option<&str>,
) -> bool {
    let a = cached_voice.unwrap_or("");
    let b = incoming_voice.unwrap_or("");
    a != b
}

/// SpeechSynthesizer wrapping the composed Piper artifact.
///
/// Clone-friendly (Arc-inside) so multiple axum handlers can hold
/// the same instance without racing on wasm bytes.
pub struct ComposedPiperSynthesizer {
    inner: Arc<Inner>,
}

struct Inner {
    #[allow(dead_code)]
    component_wasm: PathBuf,
    model_dir: PathBuf,
    /// Pre-compiled piper artifact. Reused across every call so
    /// per-synth cost is just the fresh `SelectedSyncInstance`
    /// instantiation + the guest-side synthesis itself.
    pre: PiperPre,
}

impl std::fmt::Debug for ComposedPiperSynthesizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposedPiperSynthesizer")
            .field("component_wasm", &self.inner.component_wasm)
            .field("model_dir", &self.inner.model_dir)
            .finish()
    }
}

impl ComposedPiperSynthesizer {
    /// Preload the composed wasm and validate both paths exist.
    /// Returns an error rather than panicking so `ServerState`
    /// construction can surface a startup diagnostic.
    pub fn new(component_wasm: PathBuf, model_dir: PathBuf) -> anyhow::Result<Self> {
        if !component_wasm.is_file() {
            anyhow::bail!(
                "composed piper wasm not found at {}; run \
                 scripts/compose-piper-tts.sh first",
                component_wasm.display()
            );
        }
        let voice_dir = model_dir.join("piper-voice");
        if !voice_dir.is_dir() {
            anyhow::bail!(
                "piper-voice dir not found at {}; run \
                 cognition-models/piper-voice/fetch.sh (the \
                 vendored config.json is committed; model.onnx \
                 downloads via that script)",
                voice_dir.display()
            );
        }
        let pre = make_pre(&component_wasm)?;

        Ok(Self {
            inner: Arc::new(Inner {
                component_wasm,
                model_dir,
                pre,
            }),
        })
    }

    fn build_request(
        &self,
        input: &str,
        options: &SpeechOptions,
        cancel: Option<&CancelSignal>,
    ) -> SynthesizeRequest {
        SynthesizeRequest {
            component_wasm: self.inner.component_wasm.clone(),
            model_dir: self.inner.model_dir.clone(),
            text: input.to_string(),
            speed: if options.speed > 0.0 && (options.speed - 1.0).abs() > f32::EPSILON {
                Some(options.speed)
            } else {
                None
            },
            variation: None,
            seed: None,
            voice: nonempty(&options.voice),
            language: None,
            cancel: cancel.map(|c| {
                let c = c.clone();
                std::sync::Arc::new(move || c.is_cancelled()) as crate::host::CancelProbe
            }),
        }
    }

    fn synth_pcm(
        &self,
        input: &str,
        options: &SpeechOptions,
        cancel: Option<&CancelSignal>,
    ) -> Result<SynthesizeResult, String> {
        let req = self.build_request(input, options, cancel);
        invoke_synthesize_pre(&self.inner.pre, &req).map_err(|e| e.to_string())
    }
}

impl SpeechSynthesizer for ComposedPiperSynthesizer {
    fn synthesize(
        &self,
        input: &str,
        options: &SpeechOptions,
    ) -> Result<SynthesizedAudio, String> {
        let result = self.synth_pcm(input, options, None)?;
        encode_to_format(&result, &options.response_format)
    }

    fn synthesize_cancellable(
        &self,
        input: &str,
        options: &SpeechOptions,
        cancel: &CancelSignal,
    ) -> Result<SynthesizedAudio, String> {
        let result = self.synth_pcm(input, options, Some(cancel))?;
        encode_to_format(&result, &options.response_format)
    }

    fn synthesize_streaming(
        &self,
        input: &str,
        options: &SpeechOptions,
        cancel: &CancelSignal,
        on_chunk: &mut dyn FnMut(SynthesizedAudio) -> Result<(), String>,
    ) -> Result<(), String> {
        let req = self.build_request(input, options, Some(cancel));
        let mut cb_err: Option<String> = None;
        let stream_result =
            invoke_synthesize_chunks_pre(&self.inner.pre, &req, &mut |result: SynthesizeResult| {
                let bytes = pcm_to_i16_bytes(&result.samples);
                if let Err(e) = on_chunk(SynthesizedAudio {
                    bytes,
                    content_type: "audio/pcm".to_string(),
                }) {
                    cb_err = Some(e.clone());
                    Err(anyhow::anyhow!("on_chunk callback: {e}"))
                } else {
                    Ok(())
                }
            });
        match (stream_result, cb_err) {
            (_, Some(msg)) => Err(msg),
            (Ok(()), None) => Ok(()),
            (Err(e), None) => Err(e.to_string()),
        }
    }
}

/// Wrap a possibly-empty String into an Option, treating the empty
/// string as None.
fn nonempty(s: &str) -> Option<String> {
    if s.trim().is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn encode_to_format(
    result: &SynthesizeResult,
    format: &str,
) -> Result<SynthesizedAudio, String> {
    let fmt = if format.is_empty() { "wav" } else { format };
    match fmt {
        "wav" => Ok(SynthesizedAudio {
            bytes: pcm_to_wav_bytes(result)?,
            content_type: "audio/wav".to_string(),
        }),
        "pcm" => Ok(SynthesizedAudio {
            bytes: pcm_to_i16_bytes(&result.samples),
            content_type: "audio/pcm".to_string(),
        }),
        _ => {
            use cognition_audio::AudioEncoder;
            let channels_u16 = u16::try_from(result.channels).map_err(|_| {
                format!("piper output channel count {} exceeds u16", result.channels)
            })?;
            cognition_ffmpeg_encoder::FfmpegEncoder::new().encode(
                &result.samples,
                result.sample_rate,
                channels_u16,
                fmt,
            )
        }
    }
}

fn pcm_to_wav_bytes(result: &SynthesizeResult) -> Result<Vec<u8>, String> {
    let mut buf: Vec<u8> = Vec::with_capacity(44 + result.samples.len() * 2);
    write_wav_16le(
        &mut buf,
        result.sample_rate,
        result.channels,
        &result.samples,
    )
    .map_err(|e| e.to_string())?;
    Ok(buf)
}

fn pcm_to_i16_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let q = (clamped * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    out
}

fn write_wav_16le<W: std::io::Write>(
    out: &mut W,
    sample_rate: u32,
    channels: u32,
    samples: &[f32],
) -> std::io::Result<()> {
    let bits_per_sample = 16_u16;
    let channels_u16 = channels as u16;
    let byte_rate = sample_rate * channels * (bits_per_sample as u32 / 8);
    let block_align = channels_u16 * bits_per_sample / 8;
    let data_bytes = (samples.len() as u32) * (bits_per_sample as u32 / 8);
    let riff_size = 36 + data_bytes;

    out.write_all(b"RIFF")?;
    out.write_u32::<LittleEndian>(riff_size)?;
    out.write_all(b"WAVE")?;

    out.write_all(b"fmt ")?;
    out.write_u32::<LittleEndian>(16)?;
    out.write_u16::<LittleEndian>(1)?;
    out.write_u16::<LittleEndian>(channels_u16)?;
    out.write_u32::<LittleEndian>(sample_rate)?;
    out.write_u32::<LittleEndian>(byte_rate)?;
    out.write_u16::<LittleEndian>(block_align)?;
    out.write_u16::<LittleEndian>(bits_per_sample)?;

    out.write_all(b"data")?;
    out.write_u32::<LittleEndian>(data_bytes)?;
    for s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let q = (clamped * i16::MAX as f32).round() as i16;
        out.write_i16::<LittleEndian>(q)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_result() -> SynthesizeResult {
        SynthesizeResult {
            sample_rate: 22050,
            channels: 1,
            samples: vec![0.0, 0.5, -0.5, 1.0, -1.0],
            inference_seconds: 0.0,
        }
    }

    #[test]
    fn encode_wav_returns_riff_header_and_correct_mime() {
        let audio = encode_to_format(&dummy_result(), "wav").unwrap();
        assert_eq!(audio.content_type, "audio/wav");
        assert_eq!(&audio.bytes[..4], b"RIFF");
        assert_eq!(&audio.bytes[8..12], b"WAVE");
        assert_eq!(audio.bytes.len(), 44 + 10);
    }

    #[test]
    fn encode_pcm_returns_i16_bytes_and_pcm_mime() {
        let audio = encode_to_format(&dummy_result(), "pcm").unwrap();
        assert_eq!(audio.content_type, "audio/pcm");
        assert_eq!(audio.bytes.len(), 10);
    }

    #[test]
    fn encode_empty_format_defaults_to_wav() {
        let audio = encode_to_format(&dummy_result(), "").unwrap();
        assert_eq!(audio.content_type, "audio/wav");
    }

    #[test]
    fn encode_unknown_format_errors_via_ffmpeg_encoder() {
        let err = encode_to_format(&dummy_result(), "not-a-real-codec").unwrap_err();
        assert!(
            err.contains("not-a-real-codec"),
            "error should name the unknown format tag: {err}"
        );
    }

    #[test]
    fn encode_mp3_delegates_to_ffmpeg_encoder() {
        if which_ffmpeg().is_none() {
            eprintln!("skipping: system ffmpeg not on $PATH");
            return;
        }
        let audio = encode_to_format(&dummy_result(), "mp3").unwrap();
        assert_eq!(audio.content_type, "audio/mpeg");
        assert!(
            audio.bytes.len() >= 3 && &audio.bytes[..3] == b"ID3",
            "expected mp3 ID3v2 tag at start, got {:x?}",
            &audio.bytes[..4.min(audio.bytes.len())]
        );
    }

    #[test]
    fn encode_flac_delegates_to_ffmpeg_encoder() {
        if which_ffmpeg().is_none() {
            eprintln!("skipping: system ffmpeg not on $PATH");
            return;
        }
        let audio = encode_to_format(&dummy_result(), "flac").unwrap();
        assert_eq!(audio.content_type, "audio/flac");
        assert!(
            audio.bytes.len() >= 4 && &audio.bytes[..4] == b"fLaC",
            "expected FLAC magic at start, got {:x?}",
            &audio.bytes[..4.min(audio.bytes.len())]
        );
    }

    fn which_ffmpeg() -> Option<std::path::PathBuf> {
        for dir in std::env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        {
            let cand = dir.join("ffmpeg");
            if cand.is_file() {
                return Some(cand);
            }
        }
        None
    }

    #[test]
    fn nonempty_treats_empty_and_whitespace_as_none() {
        assert_eq!(nonempty(""), None);
        assert_eq!(nonempty("   "), None);
        assert_eq!(nonempty("\t\n"), None);
        assert_eq!(nonempty("alloy"), Some("alloy".to_string()));
        assert_eq!(
            nonempty("en_US-lessac-medium"),
            Some("en_US-lessac-medium".to_string())
        );
    }

    #[test]
    fn invalidate_same_voice_returns_false() {
        assert!(!should_invalidate_for_voice(None, None));
        assert!(!should_invalidate_for_voice(Some("alloy"), Some("alloy")));
        assert!(!should_invalidate_for_voice(
            Some("en_US-lessac-medium"),
            Some("en_US-lessac-medium"),
        ));
    }

    #[test]
    fn invalidate_different_voice_returns_true() {
        assert!(should_invalidate_for_voice(Some("alloy"), Some("nova")));
        assert!(should_invalidate_for_voice(None, Some("alloy")));
        assert!(should_invalidate_for_voice(Some("alloy"), None));
    }

    #[test]
    fn invalidate_normalizes_none_and_empty() {
        assert!(!should_invalidate_for_voice(None, Some("")));
        assert!(!should_invalidate_for_voice(Some(""), None));
        assert!(!should_invalidate_for_voice(Some(""), Some("")));
    }
}
