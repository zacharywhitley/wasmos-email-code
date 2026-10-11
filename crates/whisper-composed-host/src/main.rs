//! whisper-composed-host — Path A wasmos-linked embedder CLI for
//! `dist/whisper-ort.wasm`.
//!
//! Argument shape mirrors piper-tts-composed-host verbatim except the
//! I/O direction (audio in / text out vs text in / audio out) and
//! the whisper-specific options (--language / --prompt / --translate
//! / --temperature).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use whisper_composed_host::{run_transcribe, TranscribeRequest};

#[derive(Parser, Debug)]
#[command(
    name = "whisper-composed-host",
    about = "Wasmos-runtime-driven embedder for the composed whisper component (Path A)"
)]
struct Args {
    /// Path to the composed whisper wasm.  Default is
    /// `dist/whisper-ort.wasm` — the artifact
    /// `scripts/compose-whisper-ort.sh` produces.
    #[arg(long, default_value = "dist/whisper-ort.wasm")]
    component: PathBuf,

    /// Parent directory holding `whisper/<model-name>/` bundles
    /// (encoder.onnx + decoder.onnx + config.json).  Preopened at
    /// `/models/whisper` inside the wasi ctx.
    #[arg(long)]
    model_dir: PathBuf,

    /// Path to a WAV file to transcribe.  The CLI reads the file,
    /// converts to f32 PCM in [-1.0, 1.0], and hands the frames to
    /// transcribe().  Multi-channel WAVs are downmixed to mono by
    /// straight-averaging the channels — whisper models expect
    /// mono at 16 kHz.
    #[arg(long)]
    audio: PathBuf,

    /// Provider model hint (bundle name inside `<model_dir>/whisper/`).
    #[arg(long)]
    model: Option<String>,

    /// BCP-47 language hint (`en`, `en-US`, `de`, ...).
    #[arg(long)]
    language: Option<String>,

    /// Decoder-priming string for domain vocabulary.
    #[arg(long)]
    prompt: Option<String>,

    /// Translate to English instead of transcribing in source lang.
    #[arg(long)]
    translate: bool,

    /// Sampling temperature (0.0 = greedy).  Providers with a
    /// non-sampling decoder ignore.
    #[arg(long)]
    temperature: Option<f32>,

    /// ORT execution provider (cpu / coreml / webgpu / web-gpu).
    /// Routes through the guest's
    /// `INFERENCE_PROVIDER_ORT_EP` env-var; empty string = default
    /// builder (CPU).  See design doc §3.
    #[arg(long, default_value = "cpu")]
    execution_provider: String,
}

fn main() -> Result<()> {
    let args = Args::parse();

    // Route the caller's EP selection into the two env vars the
    // stack reads.  Same shape as ocr-pipeline-composed-host:
    // ORT_EP for the wasmos-host-primitives-w48 `load` fast path;
    // INFERENCE_PROVIDER_ORT_EP for `inference-provider-ort`'s
    // `load-with-options` WIT-typed path.  `cpu` leaves both
    // unset.
    if args.execution_provider != "cpu" {
        // SAFETY: single-threaded startup, no concurrent env access.
        std::env::set_var("ORT_EP", &args.execution_provider);
        std::env::set_var("INFERENCE_PROVIDER_ORT_EP", &args.execution_provider);
    }

    let (samples, sample_rate, channels) = read_wav_to_mono_f32(&args.audio)
        .with_context(|| format!("reading {}", args.audio.display()))?;

    let req = TranscribeRequest {
        component_wasm: args.component.clone(),
        model_dir: args.model_dir.clone(),
        audio_samples: samples,
        sample_rate,
        channels,
        model: args.model,
        language: args.language,
        prompt: args.prompt,
        translate: args.translate,
        temperature: args.temperature,
        cancel: None,
    };

    eprintln!("mode:        composed (wasmos-linked)");
    eprintln!("component:   {}", args.component.display());
    eprintln!("model-dir:   {}", args.model_dir.display());
    eprintln!(
        "audio:       {} ({} samples @ {} Hz, {} channel(s))",
        args.audio.display(),
        req.audio_samples.len(),
        req.sample_rate,
        req.channels,
    );
    if let Some(l) = &req.language {
        eprintln!("language:    {}", l);
    }
    if req.translate {
        eprintln!("translate:   true");
    }

    let result = run_transcribe(&req).context("run_transcribe")?;

    eprintln!(
        "inference:   {:.3}s ({} chars)",
        result.inference_seconds,
        result.text.len(),
    );
    println!("{}", result.text);

    // Slice B.2 shutdown-order workaround (same as
    // ocr-pipeline-composed-host): on `--execution-provider
    // web-gpu`, bypass Rust Drop + C++ static destructors via
    // `libc::_exit(0)` so the Dawn+ORT teardown mutex-lock doesn't
    // fire.  Output has flushed above; nothing in this CLI depends
    // on destructors running.
    if args.execution_provider.eq_ignore_ascii_case("web-gpu")
        || args.execution_provider.eq_ignore_ascii_case("webgpu")
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        // SAFETY: no I/O in flight; buffers flushed above.
        unsafe {
            libc::_exit(0);
        }
    }

    Ok(())
}

/// Load a WAV file into f32 PCM, downmixing multi-channel input to
/// mono by straight-averaging channels.  Whisper expects mono; the
/// CLI does the downmix here rather than at the guest boundary so
/// the WIT surface stays codec-agnostic.
///
/// Doesn't resample — the caller is responsible for handing whisper
/// its expected sample rate (16 kHz for the openai/* Whisper family).
/// The composed component's preprocessor stage does mel-spectrogram
/// framing from whatever sample rate it's given; a mismatched rate
/// produces garbage transcriptions but not a hard error.
fn read_wav_to_mono_f32(path: &std::path::Path) -> Result<(Vec<f32>, u32, u32)> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let sample_rate = spec.sample_rate;
    let channels = spec.channels as u32;

    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(anyhow::Error::from)?,
        hound::SampleFormat::Int => {
            let bits = spec.bits_per_sample as u32;
            let denom = ((1u64 << (bits - 1)) - 1) as f32;
            reader
                .samples::<i32>()
                .map(|r| r.map(|s| (s as f32) / denom))
                .collect::<Result<_, _>>()
                .map_err(anyhow::Error::from)?
        }
    };

    if channels == 1 {
        return Ok((raw, sample_rate, 1));
    }

    // Downmix: average `channels` interleaved samples per frame.
    let frames = raw.len() / channels as usize;
    let mut mono = Vec::with_capacity(frames);
    for frame in 0..frames {
        let start = frame * channels as usize;
        let mut acc = 0.0f32;
        for c in 0..channels as usize {
            acc += raw[start + c];
        }
        mono.push(acc / channels as f32);
    }
    Ok((mono, sample_rate, 1))
}
