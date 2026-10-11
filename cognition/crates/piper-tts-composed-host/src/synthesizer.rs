//! `cognition-audio::SpeechSynthesizer` adapter over the composed
//! Piper artifact. Lets `cognition-openai-server`'s
//! `with_speech_synthesizer(Arc<dyn SpeechSynthesizer>)` slot host
//! the wasm-first Piper pipeline alongside (or in place of) the
//! native `cognition-piper::PiperSynthesizer`.
//!
//! # Lifecycle
//!
//! `ComposedPiperSynthesizer::new(component_wasm, model_dir)` sanity
//! checks that both paths exist; each `synthesize()` call
//! instantiates a fresh wasmtime `Store` and drives the composed
//! component through `run_synthesize`. The wasm bytes + tokio
//! runtime + wasmtime `Engine` are shared across calls (stored on
//! the synthesizer); the `Store` + `Instance` are per-call so the
//! ORT session inside `inference-provider-ort` is freshly loaded
//! each time (matches the current
//! `piper-tts-component::Guest::synthesize` guest side, which calls
//! `load("piper-voice")` per invocation).
//!
//! A persistent-engine variant that keeps the ORT session cached
//! across calls is a Phase-6 follow-up (see `docs/cognition-audio-
//! wasm-migration.md`); it needs a WIT extension so the guest can
//! signal "reuse the last-loaded model" instead of `load()`-ing
//! every call.
//!
//! # Output-format support
//!
//! - `"wav"` and `"pcm"` — inline. WAV wraps the composed
//!   pipeline's f32 samples with a 16-bit little-endian RIFF
//!   header (via [`crate::write_wav_to`]'s inline writer); PCM
//!   returns the raw i16-quantised samples with the same clamp
//!   the WAV writer uses.
//! - anything else — bail with a clear-enough
//!   `SpeechError`-shaped string so callers know the composed
//!   lane doesn't do container transcoding yet. Passing through
//!   `crates/ffmpeg-encoder-adapter/` is a follow-on.

use std::path::PathBuf;
use std::sync::Arc;

use byteorder::{LittleEndian, WriteBytesExt};
use cognition_audio::{SpeechOptions, SpeechSynthesizer, SynthesizedAudio};
use cognition_llm::CancelSignal;
use wasmtime::component::Component;
use wasmtime::Engine;

use crate::{invoke_synthesize, invoke_synthesize_chunks, SynthesizeRequest, SynthesizeResult};

/// Task #794 prerequisite: identify what needs to invalidate a
/// cached (Store, Instance, HostState) triple across synth calls.
///
/// Voice selection lives inside the request (piper-tts-component
/// reads `voice` off `SynthesisOptions` and passes it to
/// `inf::load(voice_name)`).  If the SECOND call names a different
/// voice than the FIRST, the guest calls `inf::load` with a new
/// name — the provider materializes a new ORT session, which
/// nullifies the "persistent ORT session" win the whole
/// persistent-Instance work is aiming for.
///
/// The cheap fix is: when the cached session was built for voice
/// X and the incoming request names voice Y, tear the cache down
/// and rebuild.  Callers that flip voices per request pay the full
/// cost every call (same as today) — but the mainline
/// one-voice-per-service workload (typical TTS deployments) gets
/// the full amortization.
///
/// A future refinement could keep a small per-voice cache map
/// (LRU sized to N) so a workload alternating between 2-3 voices
/// still amortizes.  Not in this slice — start with single-slot.
///
/// This function is here (not in host::) because it consults
/// SynthesizeRequest, which is a crate-root type.
pub fn should_invalidate_for_voice(
    cached_voice: Option<&str>,
    incoming_voice: Option<&str>,
) -> bool {
    // Normalize None ≡ "" ≡ default voice.  A request that leaves
    // voice unset should not invalidate a cache built by another
    // request that also left it unset.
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
    component_wasm: PathBuf,
    model_dir: PathBuf,
    /// Preloaded once at new() so each synth call skips
    /// Component::from_file (wasm parse + validate + cranelift
    /// compile, ~50-100ms for the 9 MB piper composed artifact).
    engine: Engine,
    #[allow(dead_code)]
    component: Component,
    /// Pre-built + pre-resolved instantiator for the piper-composed
    /// world (task #729).  Skips per-call Linker construction +
    /// linker resolution against the Component — measurable extra
    /// win on top of the preloaded Component above (a linker with
    /// wasmos + wasi + host:onnx-runtime + host:artifact-service +
    /// cancel takes ~5-30ms to build; the resolution step against
    /// a 9 MB component takes a few more ms).
    ///
    /// Store + HostState default to per-call (safe: cancel probes
    /// are per-request; one call's guest state can't leak into the
    /// next).  Opt-in persistent-Instance path (#794) — enabled by
    /// PIPER_COMPOSED_PERSISTENT_INSTANCE=1 — stashes a Mutex-
    /// guarded (Store, PiperComposed, voice) triple in
    /// [`Inner::cached_session`] and reuses it across compatible
    /// calls.  Callers wanting parallelism hold multiple
    /// ComposedPiperSynthesizer objects (each with its own cache).
    instance_pre: crate::host::PiperComposedPre<crate::host::HostState>,

    /// Persistent-Instance cache (#794 slice 2).  Only populated
    /// when PIPER_COMPOSED_PERSISTENT_INSTANCE=1 was set at
    /// synthesizer construction.  Guarded by a Mutex so concurrent
    /// synth calls serialize on the cached session; a caller that
    /// wants parallelism holds multiple synthesizers.
    cached_session: std::sync::Mutex<Option<CachedSession>>,
}

/// One cached (Store, PiperComposed, voice) triple.  Kept off the
/// public API — callers only see the synthesize() facade.
struct CachedSession {
    store: wasmtime::Store<crate::host::HostState>,
    piper: crate::host::PiperComposed,
    /// The voice the cached Store's ORT session table is warmed
    /// for.  `None` = default voice.  A request with a different
    /// voice triggers cache eviction via
    /// [`should_invalidate_for_voice`].
    voice: Option<String>,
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
    pub fn new(
        component_wasm: PathBuf,
        model_dir: PathBuf,
    ) -> anyhow::Result<Self> {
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
        let engine = crate::build_engine()?;
        let component = Component::from_file(&engine, &component_wasm)
            .map_err(anyhow::Error::from)?;

        // Build the Linker + InstancePre once so every synth call
        // can skip both (task #729).  Linker gets the wasmos +
        // wasi + host:onnx-runtime + host:artifact-service +
        // cancel registrations, then `instantiate_pre` resolves
        // the composed component's imports against it — both
        // operations are idempotent, so caching is safe.  Fresh
        // Store + HostState per call keeps cancel probes
        // per-request.
        let mut linker =
            wasmtime::component::Linker::<crate::host::HostState>::new(&engine);
        crate::host::add_to_linker_composed(
            &engine,
            &mut linker,
            &component,
            model_dir.clone(),
        )?;
        let instance_pre = crate::host::PiperComposedPre::new(
            linker.instantiate_pre(&component)
                .map_err(anyhow::Error::from)?,
        )
        .map_err(anyhow::Error::from)?;

        Ok(Self {
            inner: Arc::new(Inner {
                component_wasm,
                model_dir,
                engine,
                component,
                instance_pre,
                cached_session: std::sync::Mutex::new(None),
            }),
        })
    }

    /// True iff the persistent-Instance cache is active for this
    /// synthesizer.  Opt-in via `PIPER_COMPOSED_PERSISTENT_INSTANCE=1`
    /// on the process env at construction time (or any time before
    /// the first synth call — read fresh on each check).
    fn persistent_instance_enabled(&self) -> bool {
        std::env::var_os("PIPER_COMPOSED_PERSISTENT_INSTANCE").is_some()
    }

    fn build_request(
        &self,
        input: &str,
        options: &SpeechOptions,
        cancel: Option<&CancelSignal>,
    ) -> SynthesizeRequest {
        // Map cognition-audio SpeechOptions → composed pipeline's
        // per-request knobs. `voice` is the OpenAI-style voice slug
        // in SpeechOptions (empty when unset); the composed
        // pipeline reads it as a Piper voice-bundle name. `model`
        // in SpeechOptions is the TTS backend selector ("tts-1"),
        // NOT the voice — deliberately not forwarded.
        //
        // `cancel` — when Some, we install a CancelProbe on the
        // wasmtime store that closes over a clone of the signal.
        // The guest polls via `tegmentum:ai/cancel.is-cancelled`
        // between sentences, so a mid-synth cancel takes effect at
        // the next sentence boundary. cognition_llm::CancelSignal
        // is Arc-inside so the clone is cheap.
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
                std::sync::Arc::new(move || c.is_cancelled())
                    as crate::host::CancelProbe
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

        // Two paths depending on the PIPER_COMPOSED_PERSISTENT_INSTANCE
        // env var (#794 slice 2):
        //
        //   - Default: per-call fresh Store + HostState + Instance
        //     against the cached PiperComposedPre from #729.  Safe
        //     for concurrent callers; pays wasmtime instantiation
        //     cost (~5-30ms) per call plus the guest-side ORT
        //     session load every request.
        //
        //   - PIPER_COMPOSED_PERSISTENT_INSTANCE=1: single-slot
        //     Mutex-guarded cache of (Store, PiperComposed, voice).
        //     Serializes concurrent calls on this synthesizer;
        //     callers wanting parallelism hold multiple
        //     ComposedPiperSynthesizer objects.  Voice change
        //     (per should_invalidate_for_voice) evicts the cache.
        if self.persistent_instance_enabled() {
            self.synth_pcm_cached(&req)
        } else {
            crate::invoke_synthesize_pre(
                &self.inner.engine,
                &self.inner.instance_pre,
                &req,
            )
            .map_err(|e| e.to_string())
        }
    }

    /// Persistent-Instance path.  Takes the cache mutex; either
    /// reuses the cached (Store, PiperComposed) triple or builds
    /// a new one; runs the synth; puts the session back in the
    /// cache for the next call.
    ///
    /// A voice change (or first call after a fresh synthesizer)
    /// tears down and rebuilds.  Every reuse swaps in the
    /// per-request cancel probe via HostState::set_cancel /
    /// clear_cancel — one of the #794 prerequisites.
    fn synth_pcm_cached(&self, req: &SynthesizeRequest) -> Result<SynthesizeResult, String> {
        use wasmtime::Store;
        let mut slot = self
            .inner
            .cached_session
            .lock()
            .map_err(|e| format!("persistent-instance mutex poisoned: {e}"))?;

        // Evict if the cached session was built for a different
        // voice than the incoming request names.
        if let Some(cached) = slot.as_ref() {
            if should_invalidate_for_voice(cached.voice.as_deref(), req.voice.as_deref()) {
                *slot = None;
            }
        }

        // Build a fresh cached session when the slot is empty.
        if slot.is_none() {
            let mut state = crate::host::HostState::new_composed(req.model_dir.clone());
            if let Some(probe) = req.cancel.clone() {
                state = state.with_cancel(probe);
            }
            let mut store = Store::new(&self.inner.engine, state);
            let piper = crate::block_on(async {
                self.inner
                    .instance_pre
                    .instantiate_async(&mut store)
                    .await
            })
            .map_err(|e| format!("instantiate composed component under wasmos-runtime: {e}"))?;
            *slot = Some(CachedSession {
                store,
                piper,
                voice: req.voice.clone(),
            });
        } else {
            // Reuse path: swap in the per-request cancel probe
            // (or clear back to the default) so the prior call's
            // probe doesn't leak into this one.
            let cached = slot.as_mut().expect("just filled above");
            let state = cached.store.data_mut();
            match req.cancel.clone() {
                Some(probe) => state.set_cancel(probe),
                None => state.clear_cancel(),
            }
        }

        let cached = slot.as_mut().expect("cache populated above");
        let speech = cached.piper.tegmentum_ai_speech();
        let options = crate::host::exports::tegmentum::ai::speech::SynthesisOptions {
            speed: req.speed,
            variation: req.variation,
            seed: req.seed,
            voice: req.voice.clone(),
            language: req.language.clone(),
        };

        // Same invoke shape as invoke_synthesize_chunks_pre, but
        // against the cached store.
        let result = crate::block_on(async {
            speech
                .call_synthesize_chunks(&mut cached.store, &req.text, Some(&options))
                .await
        })
        .map_err(|e| format!("component trapped calling synthesize-chunks(): {e}"))?;

        let chunks = match result {
            Ok(cs) => cs,
            Err(e) => return Err(format!("synthesize-chunks() returned error: {e:?}")),
        };

        // Concatenate chunks into the single-audio SynthesizeResult
        // shape synth_pcm's callers expect.  Mirrors the collapse
        // invoke_synthesize does at the crate root.
        let mut collected: Vec<f32> = Vec::new();
        let mut sample_rate = 0u32;
        let mut channels = 0u32;
        for c in chunks {
            if sample_rate == 0 {
                sample_rate = c.sample_rate;
                channels = c.channels;
            }
            collected.extend(c.samples);
        }
        Ok(SynthesizeResult {
            sample_rate,
            channels,
            samples: collected,
            inference_seconds: 0.0,
        })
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
        // Real barge-in: the CancelSignal is closed over as a
        // CancelProbe on the wasmtime store; the guest polls it
        // via `tegmentum:ai/cancel.is-cancelled` between sentence
        // chunks. A cancel flip mid-sentence-graph-pass doesn't
        // interrupt that pass (ORT is synchronous), but no more
        // sentences run — the returned audio is the concatenation
        // of everything synthesized before the flip.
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
        // Progressive per-sentence streaming via the composed
        // pipeline's synthesize-chunks WIT verb. Each chunk is
        // handed to on_chunk as raw PCM (content_type =
        // "audio/pcm") per the trait doc — the realtime driver
        // concats to build the final utterance, or forwards
        // each as its own response.audio.delta frame.
        //
        // response_format is intentionally ignored here — same
        // rationale as cognition-piper::synthesize_streaming:
        // container formats (WAV, MP3, ...) can't be concat'd
        // across independent encode() calls, so PCM is the only
        // shape that composes.
        let req = self.build_request(input, options, Some(cancel));
        let mut cb_err: Option<String> = None;
        let stream_result = invoke_synthesize_chunks(
            &self.inner.engine,
            &self.inner.component,
            &req,
            &mut |result: SynthesizeResult| -> anyhow::Result<()> {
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
            },
        );
        // Prefer the callback's own error message when it fired —
        // gives the caller a cleaner shape than the wrapped
        // "on_chunk callback: …".
        match (stream_result, cb_err) {
            (_, Some(msg)) => Err(msg),
            (Ok(()), None) => Ok(()),
            (Err(e), None) => Err(e.to_string()),
        }
    }
}

/// Wrap a possibly-empty String into an Option, treating the
/// empty string as None. cognition-audio's SpeechOptions uses
/// `String` (not `Option<String>`) for `voice` and defaults to
/// "" when unset — the composed component treats "" the same
/// way, but converting once here keeps the empty-check out of
/// every downstream call site.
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
        // Two formats handled inline — wav is a 44-byte header
        // over the f32→s16 samples, pcm is the raw s16 body.
        // Both stay independent of any system tool so the base
        // deployment shape needs no external ffmpeg.
        "wav" => Ok(SynthesizedAudio {
            bytes: pcm_to_wav_bytes(result)?,
            content_type: "audio/wav".to_string(),
        }),
        "pcm" => Ok(SynthesizedAudio {
            bytes: pcm_to_i16_bytes(&result.samples),
            content_type: "audio/pcm".to_string(),
        }),
        // Compressed formats route through FfmpegEncoder (task
        // #732).  cognition-ffmpeg-encoder shells out to the
        // system `ffmpeg` binary per call; every OS package
        // manager ships an ffmpeg with mp3 / opus / flac / aac
        // / ogg configured, so this covers the whole codec
        // matrix without linking libav*.  A caller who wants a
        // pure-in-process encoder can plug their own
        // AudioEncoder impl at a higher layer (cognition-
        // openai-server holds the trait object) — the FfmpegEncoder
        // delegation here is the default that works out of the
        // box.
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

/// Same clamp+quantise as `crate::write_wav_16le` for consistency
/// between the pcm chunk and the wav's data section.
fn pcm_to_i16_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let q = (clamped * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    out
}

/// Duplicated from crate::write_wav_16le so this module doesn't
/// depend on crate-private items — trivial 44-byte header + i16
/// samples. Kept in one place at the crate root's tests to gate the
/// bit-exact shape.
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
        // 5 samples * 2 bytes + 44 header
        assert_eq!(audio.bytes.len(), 44 + 10);
    }

    #[test]
    fn encode_pcm_returns_i16_bytes_and_pcm_mime() {
        let audio = encode_to_format(&dummy_result(), "pcm").unwrap();
        assert_eq!(audio.content_type, "audio/pcm");
        // 5 samples * 2 bytes/sample = 10 bytes, no header
        assert_eq!(audio.bytes.len(), 10);
    }

    #[test]
    fn encode_empty_format_defaults_to_wav() {
        let audio = encode_to_format(&dummy_result(), "").unwrap();
        assert_eq!(audio.content_type, "audio/wav");
    }

    #[test]
    fn encode_unknown_format_errors_via_ffmpeg_encoder() {
        // Compressed formats route through FfmpegEncoder (task
        // #732 wiring).  An unknown tag surfaces as its
        // UnsupportedFormat error — verify the string names the
        // tag so callers see which format failed.  Doesn't require
        // ffmpeg to actually be on $PATH: FfmpegEncoder's format
        // switch runs BEFORE the subprocess spawn.
        let err = encode_to_format(&dummy_result(), "not-a-real-codec").unwrap_err();
        assert!(
            err.contains("not-a-real-codec"),
            "error should name the unknown format tag: {err}"
        );
    }

    #[test]
    fn encode_mp3_delegates_to_ffmpeg_encoder() {
        // Skip when ffmpeg isn't on $PATH — CI without ffmpeg
        // still runs the rest of the tests.  When ffmpeg IS
        // available the call should succeed and produce mp3
        // bytes with the right MIME.
        if which_ffmpeg().is_none() {
            eprintln!("skipping: system ffmpeg not on $PATH");
            return;
        }
        let audio = encode_to_format(&dummy_result(), "mp3").unwrap();
        assert_eq!(audio.content_type, "audio/mpeg");
        // ffmpeg's mp3 muxer prepends an ID3v2 tag by default,
        // so the file starts with "ID3" (`49 44 33`) — the MP3
        // frame-sync `0xFF` shows up after the tag length.  Both
        // shapes are valid mp3; ID3 first is the one ffmpeg
        // actually writes.
        assert!(
            audio.bytes.len() >= 3 && &audio.bytes[..3] == b"ID3",
            "expected mp3 ID3v2 tag at start, got {:x?}",
            &audio.bytes[..4.min(audio.bytes.len())]
        );
    }

    #[test]
    fn encode_flac_delegates_to_ffmpeg_encoder() {
        // Companion to the mp3 test — FLAC is easier to
        // recognize (magic bytes `fLaC` right at the start).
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
        assert_eq!(nonempty("en_US-lessac-medium"), Some("en_US-lessac-medium".to_string()));
    }

    // ─── #794 prerequisite gates ─────────────────────────────

    #[test]
    fn invalidate_same_voice_returns_false() {
        // Two calls both requesting the same voice → reuse cached
        // session.  Covers both None ≡ default and explicit names.
        assert!(!should_invalidate_for_voice(None, None));
        assert!(!should_invalidate_for_voice(Some("alloy"), Some("alloy")));
        assert!(!should_invalidate_for_voice(
            Some("en_US-lessac-medium"),
            Some("en_US-lessac-medium"),
        ));
    }

    #[test]
    fn invalidate_different_voice_returns_true() {
        // Voice change → tear down + rebuild.  Covers both
        // directions (asymmetric args) and the None→Some /
        // Some→None transitions.
        assert!(should_invalidate_for_voice(Some("alloy"), Some("nova")));
        assert!(should_invalidate_for_voice(None, Some("alloy")));
        assert!(should_invalidate_for_voice(Some("alloy"), None));
    }

    #[test]
    fn invalidate_normalizes_none_and_empty() {
        // Callers up-stream sometimes hand in Some("") as "no voice
        // set" rather than None.  The normalization inside the
        // predicate treats both as the same default-voice slot.
        assert!(!should_invalidate_for_voice(None, Some("")));
        assert!(!should_invalidate_for_voice(Some(""), None));
        assert!(!should_invalidate_for_voice(Some(""), Some("")));
    }
}
