// Path A composed-host embedder for `dist/piper.static-table.wasm`,
// with wasmos-runtime as the driver instead of raw wasmtime.
//
// Migrated 2026-10-11 (cognition ADR-0029 arc) from world-level
// `wasmtime::component::bindgen!` + Engine/Store/Linker triad onto
// `wasmos_runtime_select::SelectedSyncRuntime` + `instance.
// call_export` with hand-marshalled `Value` args/returns. Mirrors
// the `whisper-composed-host` sibling in structure (same abstraction
// surface, inverse WIT direction: text-in / audio-out instead of
// audio-in / text-out).
//
// Public API preserved: `SynthesizeRequest` + `SynthesizeResult` +
// `run_synthesize` + `run_synthesize_streaming` + the pre-based
// fast-path entries + `write_wav_to` + `parse_provider_manifest` +
// `ComposedPiperSynthesizer`. Pre type is now [`PiperPre`] — a
// `CompiledComponent` + the `SelectedSyncRuntime` that compiled it;
// callers that previously fed a wasmtime `(Engine, Component)` pair
// into `invoke_synthesize*` now feed a `PiperPre` instead (built
// through [`make_pre`] / `ComposedPiperSynthesizer::new`).

pub mod host;
pub mod synthesizer;

pub use synthesizer::ComposedPiperSynthesizer;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use byteorder::{LittleEndian, WriteBytesExt};
use wasmos_runtime_api::{
    config::OptimizationLevel, CompileOptions, CompiledComponent, ComponentSource,
    ExecutionContext, RuntimeConfig, Value,
};
use wasmos_runtime_select::{SelectedSyncInstance, SelectedSyncRuntime};

/// Fully qualified method path the composed piper guest exports.
/// `tegmentum:ai/speech@0.1.0` is the WIT interface,
/// `synthesize` / `synthesize-chunks` the two functions. Mirrors
/// the version annotation `inflect-component-host` (Session 9)
/// landed on `#synthesize`.
const SPEECH_SYNTHESIZE: &str = "tegmentum:ai/speech@0.1.0#synthesize";
const SPEECH_SYNTHESIZE_CHUNKS: &str = "tegmentum:ai/speech@0.1.0#synthesize-chunks";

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

/// Pre-compiled piper artifact — reuse across many
/// `invoke_synthesize*_pre` calls without re-reading the wasm
/// bytes / re-compiling / re-building the runtime.
pub struct PiperPre {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
}

/// End-to-end: load `piper.static-table.wasm`, wire the host
/// imports, invoke `synthesize-chunks`, and hand each chunk to
/// `on_chunk` in order.
///
/// Progressive-streaming version of `run_synthesize`. Chunks come
/// out in synthesis order at the guest's natural granularity —
/// per-sentence for the shipped piper-tts-component. Callback
/// returning Err propagates as the overall return; a nested WIT-
/// side cancel (via SynthesizeRequest.cancel) truncates the chunk
/// list rather than erroring.
pub fn run_synthesize_streaming<F>(req: &SynthesizeRequest, mut on_chunk: F) -> Result<()>
where
    F: FnMut(SynthesizeResult) -> Result<()>,
{
    let pre = make_pre(&req.component_wasm)?;
    invoke_synthesize_chunks_pre(&pre, req, &mut on_chunk)
}

/// Inner path for invoking synthesize-chunks against an ALREADY
/// prepared [`PiperPre`]. Separated out so [`ComposedPiperSynthesizer`]
/// can reuse its preloaded runtime + compiled component across
/// calls without redoing the compile per invocation.
///
/// A fresh `SyncInstance` is built per call so each request's
/// cancel probe + wasi ctx are independent.
pub fn invoke_synthesize_chunks_pre<F>(
    pre: &PiperPre,
    req: &SynthesizeRequest,
    on_chunk: &mut F,
) -> Result<()>
where
    F: FnMut(SynthesizeResult) -> Result<()>,
{
    let timing_on = std::env::var_os("PIPER_COMPOSED_TIMING").is_some();

    let t_state_start = Instant::now();
    let slot = match req.cancel.clone() {
        Some(probe) => host::CancelProbeSlot::with_probe(probe),
        None => host::CancelProbeSlot::new(),
    };
    let t_state = t_state_start.elapsed();

    let t_inst_start = Instant::now();
    let mut instance = instantiate(pre, &req.model_dir, slot)?;
    let t_inst = t_inst_start.elapsed();

    let options_val = build_options_val(req);

    let started = Instant::now();
    let returned = instance
        .call_export(
            SPEECH_SYNTHESIZE_CHUNKS,
            &[Value::String(req.text.clone()), options_val],
        )
        .map_err(|e| anyhow!("call_export({SPEECH_SYNTHESIZE_CHUNKS}): {e}"))?;
    let elapsed_all = started.elapsed().as_secs_f64();

    if timing_on {
        eprintln!(
            "piper-composed-host timing: state={:.2}ms instantiate={:.2}ms guest={:.2}ms total={:.2}ms",
            t_state.as_secs_f64() * 1000.0,
            t_inst.as_secs_f64() * 1000.0,
            elapsed_all * 1000.0,
            (t_state + t_inst).as_secs_f64() * 1000.0 + elapsed_all * 1000.0,
        );
    }

    let chunks_val = single_return(returned, SPEECH_SYNTHESIZE_CHUNKS)?;
    let chunks_list = unwrap_result_ok(chunks_val, SPEECH_SYNTHESIZE_CHUNKS)?;
    let chunks = parse_audio_list(&chunks_list)?;

    let per_chunk_seconds = if chunks.is_empty() {
        0.0
    } else {
        elapsed_all / chunks.len() as f64
    };

    for (sample_rate, channels, samples) in chunks {
        on_chunk(SynthesizeResult {
            sample_rate,
            channels,
            samples,
            inference_seconds: per_chunk_seconds,
        })?;
    }
    Ok(())
}

/// Fast-path variant that drives `synthesize-chunks` and
/// concatenates every chunk into one [`SynthesizeResult`]. Used by
/// [`ComposedPiperSynthesizer::synth_pcm`] to skip Linker +
/// instantiate_pre work per call.
pub fn invoke_synthesize_pre(pre: &PiperPre, req: &SynthesizeRequest) -> Result<SynthesizeResult> {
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
    invoke_synthesize_chunks_pre(pre, req, &mut on_chunk)?;
    Ok(SynthesizeResult {
        sample_rate,
        channels,
        samples: collected_samples,
        inference_seconds,
    })
}

/// End-to-end: load `piper.static-table.wasm`, wire the host
/// imports, invoke `synthesize()`, and return the single
/// [`SynthesizeResult`]. Mirrors the pre-migration `run_synthesize`:
/// the one-shot CLI entry.
///
/// Routes through `synthesize-chunks` (concatenating chunks) so the
/// invoke shape has one path. Callers wanting the real single-shot
/// `synthesize` WIT seam can hand-roll via [`PiperPre`] +
/// `SPEECH_SYNTHESIZE`.
pub fn run_synthesize(req: &SynthesizeRequest) -> Result<SynthesizeResult> {
    let pre = make_pre(&req.component_wasm)?;
    invoke_synthesize_pre(&pre, req)
}

/// Compile + prepare the composed piper artifact once; a caller
/// with multiple requests against the same wasm reuses the
/// returned [`PiperPre`] across them.
pub fn make_pre(component_wasm: &Path) -> Result<PiperPre> {
    let bytes = std::fs::read(component_wasm)
        .with_context(|| format!("reading component {}", component_wasm.display()))?;
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config)
        .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::from(bytes),
                name: Some("piper-composed".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;
    Ok(PiperPre { runtime, component })
}

/// Build a fresh `SyncInstance` under the piper host surface with
/// `slot` plugging the cancel probe.
pub(crate) fn instantiate(
    pre: &PiperPre,
    model_dir: &Path,
    slot: host::CancelProbeSlot,
) -> Result<SelectedSyncInstance> {
    let imports = host::build_host_imports(model_dir.to_path_buf(), slot);
    let wasi = host::build_wasi(model_dir.to_path_buf());
    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(imports);
    pre.runtime
        .instantiate(&pre.component, ctx)
        .map_err(|e| anyhow!("instantiate: {e}"))
}

// ── Value marshalling helpers ─────────────────────────────────

fn build_options_val(req: &SynthesizeRequest) -> Value {
    Value::Option(Some(Box::new(Value::Record(vec![
        (
            "speed".into(),
            Value::Option(req.speed.map(|f| Box::new(Value::F32(f)))),
        ),
        (
            "variation".into(),
            Value::Option(req.variation.map(|f| Box::new(Value::F32(f)))),
        ),
        (
            "seed".into(),
            Value::Option(req.seed.map(|s| Box::new(Value::U64(s)))),
        ),
        (
            "voice".into(),
            Value::Option(req.voice.clone().map(|s| Box::new(Value::String(s)))),
        ),
        (
            "language".into(),
            Value::Option(req.language.clone().map(|s| Box::new(Value::String(s)))),
        ),
    ]))))
}

fn single_return(mut vs: Vec<Value>, where_: &str) -> Result<Value> {
    if vs.len() != 1 {
        return Err(anyhow!("{where_}: expected 1 return, got {}", vs.len()));
    }
    Ok(vs.remove(0))
}

fn unwrap_result_ok(v: Value, where_: &str) -> Result<Value> {
    match v {
        Value::Result(Ok(Some(inner))) => Ok(*inner),
        Value::Result(Ok(None)) => Err(anyhow!(
            "{where_}: result<ok=...> returned ok but harness expected a payload"
        )),
        Value::Result(Err(Some(err))) => {
            Err(anyhow!("{where_}: guest returned speech-error: {err:?}"))
        }
        Value::Result(Err(None)) => Err(anyhow!("{where_}: payload-less speech-error")),
        other => Err(anyhow!("{where_}: expected Value::Result, got {other:?}")),
    }
}

fn parse_audio_list(v: &Value) -> Result<Vec<(u32, u32, Vec<f32>)>> {
    let items = match v {
        Value::List(items) => items,
        other => return Err(anyhow!("expected Value::List of audio, got {other:?}")),
    };
    items.iter().map(parse_audio_record).collect()
}

fn parse_audio_record(v: &Value) -> Result<(u32, u32, Vec<f32>)> {
    let fields = match v {
        Value::Record(fields) => fields,
        other => return Err(anyhow!("expected audio record, got {other:?}")),
    };
    let mut sample_rate: u32 = 0;
    let mut channels: u32 = 0;
    let mut samples: Vec<f32> = Vec::new();
    for (name, val) in fields {
        match (name.as_str(), val) {
            ("sample-rate", Value::U32(n)) => sample_rate = *n,
            ("channels", Value::U32(n)) => channels = *n,
            ("samples", Value::List(items)) => {
                samples.reserve(items.len());
                for item in items {
                    if let Value::F32(f) = item {
                        samples.push(*f);
                    } else {
                        return Err(anyhow!(
                            "audio.samples: expected list<f32>, got entry {item:?}"
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    Ok((sample_rate, channels, samples))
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

/// Proof-of-manifest-parse smoke helper invoked by the CLI / tests
/// to demonstrate that the wasmos resolver can see the
/// `wasmos-provider-manifest` custom section our components embed.
/// Diagnostic-only.
pub fn parse_provider_manifest(
    bytes: &[u8],
) -> Result<wasmos_provider_manifest::ProviderManifest, wasmos_provider_manifest::BootError> {
    wasmos_provider_manifest::parse_manifest_from_wasm(bytes)
}

// Backward-compat alias so callers that still see `SPEECH_SYNTHESIZE`
// resolve through the crate root. Not a public re-export, just a
// const.
#[allow(dead_code)]
const _SPEECH_SYNTHESIZE_REF: &str = SPEECH_SYNTHESIZE;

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
        let s0 = i16::from_le_bytes([buf[44], buf[45]]);
        let s1 = i16::from_le_bytes([buf[46], buf[47]]);
        let s2 = i16::from_le_bytes([buf[48], buf[49]]);
        assert_eq!(s0, i16::MAX);
        assert_eq!(s1, i16::MIN + 1);
        assert_eq!(s2, 0);
    }

    #[test]
    fn synthesize_result_duration_matches_sample_count() {
        let result = SynthesizeResult {
            sample_rate: 22050,
            channels: 1,
            samples: vec![0.0; 22050],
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
            samples: vec![0.0; 44100],
            inference_seconds: 0.0,
        };
        assert_eq!(result.frame_count(), 22050);
        assert!((result.duration_seconds() - 1.0).abs() < 1e-9);
    }
}
