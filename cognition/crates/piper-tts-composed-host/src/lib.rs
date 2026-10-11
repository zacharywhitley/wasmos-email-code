// Path A embedder for the Phase-6 composed Piper artifact, with
// wasmos-runtime as the driver instead of raw wasmtime.
//
// Structural sibling of `crates/detect-component-wasmos-linked/`; see
// that crate's lib.rs and docs/wasmos-integration-plan.md for the
// design rationale.
//
//   - `wasmos_runtime::HostState` owns the WasiCtx and every wasmos-
//     side ResourceTable.
//   - `wasmos_runtime::add_all_to_linker` installs every host:*
//     interface wasmos ships.
//   - `wasmtime_wasi::p2::add_to_linker_async` wires wasi:preview2 on
//     top — the composed component's transitive wasi:* imports.
//   - `host:onnx-runtime/runtime@0.1.0` is added by
//     `host::add_to_linker_composed` using the shared impl from
//     `crates/wasmos-host-primitives/`.
//
// The composed artifact is `dist/piper.static-table.wasm`
// (piper_tts_component + static_table_phonemizer_component +
// inference_provider_ort plugged via `wac plug`, see
// scripts/compose-piper-tts.sh); this crate does not natively serve
// `tegmentum:ai/phonemize` or `tegmentum:ai/inference` — both
// providers are composed into the wasm.

pub mod host;
pub mod synthesizer;

pub use synthesizer::ComposedPiperSynthesizer;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use byteorder::{LittleEndian, WriteBytesExt};
use wasmtime::component::Component;
use wasmtime::{Config, Engine, Store};

/// One synthesize() request. The CLI maps --speed / --variation /
/// --seed / --voice / --language directly onto these fields; the
/// SpeechSynthesizer adapter maps from cognition-audio's
/// SpeechOptions.
pub struct SynthesizeRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub text: String,
    pub speed: Option<f32>,
    pub variation: Option<f32>,
    pub seed: Option<u64>,
    /// Voice-selection hint for multi-voice providers. None →
    /// component default (piper-voice / vendored fixture).
    pub voice: Option<String>,
    /// Language / locale hint. None → component default
    /// (en-us / the espeak-ng voice code piper is trained on).
    pub language: Option<String>,
    /// Cancel probe for cooperative barge-in. None → non-
    /// cancellable (default `|| false`). Guest polls between
    /// sentence chunks; cancelled runs return whatever was
    /// synthesized so far.
    pub cancel: Option<host::CancelProbe>,
}

/// Result — one synthesised utterance in the model's native format
/// plus wall-clock inference time. Mirrors the composed component's
/// `tegmentum:ai/speech.audio` record.
pub struct SynthesizeResult {
    pub sample_rate: u32,
    pub channels: u32,
    /// f32 PCM in [-1.0, 1.0], interleaved by frame for
    /// multi-channel (channels == 1 in the shipped Piper voices).
    pub samples: Vec<f32>,
    pub inference_seconds: f64,
}

impl SynthesizeResult {
    /// Total sample count. `samples.len() == channels * frame_count`.
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// Frame count == duration in seconds * sample_rate.
    pub fn frame_count(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels as usize
        }
    }

    /// Duration in seconds. Rounds to the nearest sub-microsecond.
    pub fn duration_seconds(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frame_count() as f64 / self.sample_rate as f64
        }
    }
}

/// End-to-end: load `piper.static-table.wasm`, wire the linker,
/// invoke `synthesize-chunks` (the WIT streaming verb), and hand
/// each chunk to `on_chunk` in order.
///
/// Progressive-streaming version of `run_synthesize`. Chunks come
/// out in synthesis order at the guest's natural granularity —
/// per-sentence for the shipped piper-tts-component. Callback
/// returning Err propagates as the overall return; a nested WIT-
/// side cancel (via SynthesizeRequest.cancel) truncates the chunk
/// list rather than erroring.
pub fn run_synthesize_streaming<F>(
    req: &SynthesizeRequest,
    mut on_chunk: F,
) -> Result<()>
where
    F: FnMut(SynthesizeResult) -> Result<()>,
{
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_synthesize_chunks(&engine, &component, req, &mut on_chunk)
}

/// Inner path for invoking synthesize-chunks against an ALREADY
/// parsed + compiled `Component`. Separated out so
/// `ComposedPiperSynthesizer` can reuse its preloaded engine +
/// component across calls without redoing `Component::from_file`
/// per invocation.
///
/// This variant rebuilds Linker + resolves it against the
/// Component per call, which costs ~5-30ms on top of the actual
/// synth work.  `ComposedPiperSynthesizer` uses the faster
/// [`invoke_synthesize_chunks_pre`] entry point instead; this
/// one is retained for CLI callers (`run_synthesize_streaming`)
/// that are one-shot and don't benefit from caching a pre.
pub fn invoke_synthesize_chunks<F>(
    engine: &Engine,
    component: &Component,
    req: &SynthesizeRequest,
    on_chunk: &mut F,
) -> Result<()>
where
    F: FnMut(SynthesizeResult) -> Result<()>,
{
    let mut linker = wasmtime::component::Linker::<host::HostState>::new(engine);
    host::add_to_linker_composed(engine, &mut linker, component, req.model_dir.clone())?;
    let pre = host::PiperComposedPre::new(
        linker.instantiate_pre(component).map_err(anyhow::Error::from)?,
    )
    .map_err(anyhow::Error::from)?;
    invoke_synthesize_chunks_pre(engine, &pre, req, on_chunk)
}

/// Fast-path variant of [`invoke_synthesize_chunks`] that
/// consumes a pre-built [`host::PiperComposedPre`] instead of
/// rebuilding the Linker + resolving it per call
/// (task #729).  Called by `ComposedPiperSynthesizer::synth_pcm`
/// to skip both.  Store + HostState are still fresh per call
/// so cancel probes are per-request and one call's guest state
/// can't leak into the next.
pub fn invoke_synthesize_chunks_pre<F>(
    engine: &Engine,
    pre: &host::PiperComposedPre<host::HostState>,
    req: &SynthesizeRequest,
    on_chunk: &mut F,
) -> Result<()>
where
    F: FnMut(SynthesizeResult) -> Result<()>,
{
    // Per-call timing instrumentation (task #789 slice 1: benchmark
    // before deciding whether persistent-Instance is worth the
    // concurrency tax).  Off by default; set
    // PIPER_COMPOSED_TIMING=1 in the environment to enable.  Emits
    // one line per synth call to stderr so the caller (piper-
    // cognition-demo, cognition-openai-server, ...) can pipe it into
    // whatever aggregator they use.
    let timing_on = std::env::var_os("PIPER_COMPOSED_TIMING").is_some();

    let t_state_start = Instant::now();
    let mut state = host::HostState::new_composed(req.model_dir.clone());
    if let Some(probe) = req.cancel.clone() {
        state = state.with_cancel(probe);
    }
    let mut store = Store::new(engine, state);
    let t_state = t_state_start.elapsed();

    let t_inst_start = Instant::now();
    let piper = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate composed component under wasmos-runtime")?;
    let t_inst = t_inst_start.elapsed();

    let speech = piper.tegmentum_ai_speech();

    let options = host::exports::tegmentum::ai::speech::SynthesisOptions {
        speed: req.speed,
        variation: req.variation,
        seed: req.seed,
        voice: req.voice.clone(),
        language: req.language.clone(),
    };

    let started = Instant::now();
    let result = block_on(async {
        speech
            .call_synthesize_chunks(&mut store, &req.text, Some(&options))
            .await
    })
    .map_err(anyhow::Error::from)
    .context("component trapped calling synthesize-chunks()")?;
    let elapsed_all = started.elapsed().as_secs_f64();

    if timing_on {
        // Total = Store+HostState construction + Instance
        // instantiation + guest synthesize (which includes the
        // first-call ORT session load).  Persistent-Instance
        // (#789 slice 2) would collapse the first two columns to
        // ~0 for warm calls; the "guest" column tells us whether
        // that alone is worth the lifecycle refactor.
        eprintln!(
            "piper-composed-host timing: state={:.2}ms instantiate={:.2}ms guest={:.2}ms total={:.2}ms",
            t_state.as_secs_f64() * 1000.0,
            t_inst.as_secs_f64() * 1000.0,
            elapsed_all * 1000.0,
            (t_state + t_inst).as_secs_f64() * 1000.0 + elapsed_all * 1000.0,
        );
    }

    let chunks = match result {
        Ok(cs) => cs,
        Err(e) => anyhow::bail!("synthesize-chunks() returned error: {e:?}"),
    };

    let per_chunk_seconds = if chunks.is_empty() {
        0.0
    } else {
        elapsed_all / chunks.len() as f64
    };

    for audio in chunks {
        on_chunk(SynthesizeResult {
            sample_rate: audio.sample_rate,
            channels: audio.channels,
            samples: audio.samples,
            inference_seconds: per_chunk_seconds,
        })?;
    }
    Ok(())
}

/// Same relationship as `invoke_synthesize_chunks` → single-audio
/// `invoke_synthesize`. Reuses a preloaded engine + component so
/// `ComposedPiperSynthesizer` can skip the parse per call.
pub fn invoke_synthesize(
    engine: &Engine,
    component: &Component,
    req: &SynthesizeRequest,
) -> Result<SynthesizeResult> {
    let mut collected_samples: Vec<f32> = Vec::new();
    let mut sample_rate = 0u32;
    let mut channels = 0u32;
    let mut inference_seconds = 0.0f64;

    // Delegate through the streaming path so the wasmtime call
    // shape is one place. Concatenates chunks into the single-
    // audio shape synthesize expects. If the pipeline yielded
    // zero chunks (e.g. an all-whitespace input that survived
    // the guest's empty-check), the returned SynthesizeResult
    // has zero samples + zero sample-rate — callers should
    // treat that as "no audio", same as they would if
    // synthesize itself returned an empty vec.
    let mut on_chunk = |chunk: SynthesizeResult| -> Result<()> {
        if sample_rate == 0 {
            sample_rate = chunk.sample_rate;
            channels = chunk.channels;
        }
        inference_seconds += chunk.inference_seconds;
        collected_samples.extend(chunk.samples);
        Ok(())
    };
    invoke_synthesize_chunks(engine, component, req, &mut on_chunk)?;
    Ok(SynthesizeResult {
        sample_rate,
        channels,
        samples: collected_samples,
        inference_seconds,
    })
}

/// Fast-path variant of [`invoke_synthesize`] that consumes a
/// pre-built [`host::PiperComposedPre`] (task #729).  Used by
/// `ComposedPiperSynthesizer::synth_pcm` to skip Linker
/// construction + resolution per call.
pub fn invoke_synthesize_pre(
    engine: &Engine,
    pre: &host::PiperComposedPre<host::HostState>,
    req: &SynthesizeRequest,
) -> Result<SynthesizeResult> {
    let mut collected_samples: Vec<f32> = Vec::new();
    let mut sample_rate = 0u32;
    let mut channels = 0u32;
    let mut inference_seconds = 0.0f64;
    let mut on_chunk = |chunk: SynthesizeResult| -> Result<()> {
        if sample_rate == 0 {
            sample_rate = chunk.sample_rate;
            channels = chunk.channels;
        }
        inference_seconds += chunk.inference_seconds;
        collected_samples.extend(chunk.samples);
        Ok(())
    };
    invoke_synthesize_chunks_pre(engine, pre, req, &mut on_chunk)?;
    Ok(SynthesizeResult {
        sample_rate,
        channels,
        samples: collected_samples,
        inference_seconds,
    })
}

/// End-to-end: load `piper.static-table.wasm`, wire the linker through
/// wasmos-runtime + wasi + host:onnx-runtime, invoke synthesize().
/// Times only the synthesize() call so the returned duration is
/// comparable to the native `cognition-piper::PiperSynthesizer::
/// synthesize()` numbers.
pub fn run_synthesize(req: &SynthesizeRequest) -> Result<SynthesizeResult> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;

    let mut linker = wasmtime::component::Linker::<host::HostState>::new(&engine);
    host::add_to_linker_composed(&engine, &mut linker, &component, req.model_dir.clone())?;

    let mut state = host::HostState::new_composed(req.model_dir.clone());
    if let Some(probe) = req.cancel.clone() {
        state = state.with_cancel(probe);
    }
    let mut store = Store::new(&engine, state);

    let piper = block_on(async {
        host::PiperComposed::instantiate_async(&mut store, &component, &linker).await
    })
    .map_err(anyhow::Error::from)
    .context("instantiate composed component under wasmos-runtime")?;

    let speech = piper.tegmentum_ai_speech();

    let options = host::exports::tegmentum::ai::speech::SynthesisOptions {
        speed: req.speed,
        variation: req.variation,
        seed: req.seed,
        voice: req.voice.clone(),
        language: req.language.clone(),
    };

    let started = Instant::now();
    let result = block_on(async {
        speech.call_synthesize(&mut store, &req.text, Some(&options)).await
    })
    .map_err(anyhow::Error::from)
    .context("component trapped calling synthesize()")?;
    let inference_seconds = started.elapsed().as_secs_f64();

    let audio = match result {
        Ok(a) => a,
        Err(e) => anyhow::bail!("synthesize() returned error: {e:?}"),
    };

    Ok(SynthesizeResult {
        sample_rate: audio.sample_rate,
        channels: audio.channels,
        samples: audio.samples,
        inference_seconds,
    })
}

/// Drive an async future to completion. If a tokio runtime is already
/// installed on the current thread (the CLI's `#[tokio::main]` or a
/// `#[tokio::test]`) we use it; if not (a plain `#[test]`), spin up a
/// current-thread runtime for this call. On-CPU synthesis doesn't
/// yield, so current-thread is fine.
pub(crate) fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(fut)),
        Err(_) => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build tokio current-thread runtime");
            rt.block_on(fut)
        }
    }
}

/// Build a wasmtime `Engine` compatible with wasmos-runtime's async
/// host registrations. In wasmtime 47, async support is always on and
/// `Config::async_support` is a deprecated no-op, so no explicit
/// opt-in is needed.
pub fn build_engine() -> Result<Engine> {
    let cfg = Config::new();
    Engine::new(&cfg)
        .map_err(anyhow::Error::from)
        .context("building wasmtime engine")
}

/// Write a mono/stereo 16-bit PCM WAV file to `path` from a
/// `SynthesizeResult`. Samples are f32 in [-1.0, 1.0]; the writer
/// clamps + quantises to i16.
///
/// Matches `crates/cognition-audio::WavEncoder` output format so the
/// composed-lane audio bytes are directly comparable with the native
/// reference lane.
pub fn write_wav_to(path: &Path, result: &SynthesizeResult) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let file = std::fs::File::create(path)
        .with_context(|| format!("creating {}", path.display()))?;
    let mut w = std::io::BufWriter::new(file);
    write_wav_16le(&mut w, result.sample_rate, result.channels, &result.samples)?;
    Ok(())
}

/// Inline 16-bit little-endian WAV writer. Kept in-crate so the CLI
/// doesn't have to pull cognition-audio; the composed pipeline is
/// text-in, WAV-out and this is the only place we need it.
///
/// Header follows the WAVEFORMATEX spec (44-byte RIFF/fmt/data),
/// exactly what /usr/bin/afplay + web audio players expect.
fn write_wav_16le<W: std::io::Write>(
    out: &mut W,
    sample_rate: u32,
    channels: u32,
    samples: &[f32],
) -> Result<()> {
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
    out.write_u32::<LittleEndian>(16)?; // fmt chunk size
    out.write_u16::<LittleEndian>(1)?; // PCM format
    out.write_u16::<LittleEndian>(channels_u16)?;
    out.write_u32::<LittleEndian>(sample_rate)?;
    out.write_u32::<LittleEndian>(byte_rate)?;
    out.write_u16::<LittleEndian>(block_align)?;
    out.write_u16::<LittleEndian>(bits_per_sample)?;

    out.write_all(b"data")?;
    out.write_u32::<LittleEndian>(data_bytes)?;
    for s in samples {
        // Clamp + quantise. Piper voices produce samples that
        // occasionally exceed [-1,1] on transients; hard-clipping
        // matches cognition-audio::WavEncoder.
        let clamped = s.clamp(-1.0, 1.0);
        let q = (clamped * i16::MAX as f32).round() as i16;
        out.write_i16::<LittleEndian>(q)?;
    }
    Ok(())
}

/// Proof-of-manifest-parse smoke helper invoked by the CLI / tests to
/// demonstrate that wasmos-runtime's resolver can see the
/// `wasmos-provider-manifest` custom sections our components embed
/// (per docs/wasmos-integration-plan.md §4, item 3). Diagnostic-only.
pub fn parse_provider_manifest(
    bytes: &[u8],
) -> Result<wasmos_runtime::boot::ProviderManifest, wasmos_runtime::boot::BootError> {
    wasmos_runtime::boot::parse_manifest_from_wasm(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_writer_has_valid_header() {
        let result = SynthesizeResult {
            sample_rate: 22050,
            channels: 1,
            samples: vec![0.0, 0.5, -0.5, 1.0, -1.0],
            inference_seconds: 0.0,
        };
        let mut buf: Vec<u8> = Vec::new();
        write_wav_16le(&mut buf, result.sample_rate, result.channels, &result.samples)
            .unwrap();
        assert_eq!(&buf[..4], b"RIFF");
        assert_eq!(&buf[8..12], b"WAVE");
        assert_eq!(&buf[12..16], b"fmt ");
        assert_eq!(&buf[36..40], b"data");
        // 5 samples * 2 bytes/sample = 10 data bytes; +44 header
        assert_eq!(buf.len(), 44 + 10);
    }

    #[test]
    fn wav_writer_clips_out_of_range_samples() {
        let mut buf: Vec<u8> = Vec::new();
        write_wav_16le(&mut buf, 22050, 1, &[2.0, -2.0, 0.0]).unwrap();
        // 2.0 → i16::MAX; -2.0 → i16::MIN (clamp before quantise);
        // 0.0 → 0. Header is 44 bytes; samples start at byte 44.
        let s0 = i16::from_le_bytes([buf[44], buf[45]]);
        let s1 = i16::from_le_bytes([buf[46], buf[47]]);
        let s2 = i16::from_le_bytes([buf[48], buf[49]]);
        assert_eq!(s0, i16::MAX);
        assert_eq!(s1, i16::MIN + 1); // -1.0 * i16::MAX = -32767 = i16::MIN+1
        assert_eq!(s2, 0);
    }

    #[test]
    fn synthesize_result_duration_matches_sample_count() {
        let result = SynthesizeResult {
            sample_rate: 22050,
            channels: 1,
            samples: vec![0.0; 22050], // exactly 1 second at 22050 Hz mono
            inference_seconds: 0.0,
        };
        assert_eq!(result.frame_count(), 22050);
        assert!((result.duration_seconds() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn synthesize_result_handles_stereo_frame_count() {
        let result = SynthesizeResult {
            sample_rate: 22050,
            channels: 2,
            samples: vec![0.0; 44100], // 1 second stereo
            inference_seconds: 0.0,
        };
        assert_eq!(result.frame_count(), 22050);
        assert!((result.duration_seconds() - 1.0).abs() < 1e-9);
    }
}
