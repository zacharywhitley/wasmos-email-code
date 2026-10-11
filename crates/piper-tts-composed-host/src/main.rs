// CLI for the Phase-6 wasmos-linked Piper embedder. Loads the FULL
// composed artifact (`dist/piper.static-table.wasm`) — same pattern
// as `crates/detect-component-wasmos-linked/src/main.rs`.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use piper_tts_composed_host::{
    parse_provider_manifest, run_synthesize, write_wav_to, SynthesizeRequest,
};

#[derive(Parser, Debug)]
#[command(
    name = "piper-tts-composed-host",
    about = "Wasmos-runtime-driven embedder for the composed Piper TTS component"
)]
struct Args {
    /// Path to the composed Piper wasm. Default is
    /// `dist/piper.static-table.wasm` — the artifact
    /// scripts/compose-piper-tts.sh produces.
    #[arg(long)]
    component: Option<PathBuf>,

    /// Directory containing per-model bundles. inference-provider-ort
    /// resolves `piper-voice` to `<model-dir>/piper-voice/`.
    /// Default is `~/git/cognition-models`.
    #[arg(long)]
    model_dir: Option<PathBuf>,

    /// Text to synthesise. Required.
    #[arg(long)]
    text: String,

    /// Playback-rate multiplier. 1.0 is the model's natural rate;
    /// higher is faster, lower is slower. Component default: 1.0.
    #[arg(long)]
    speed: Option<f32>,

    /// Amount of stochastic variation between takes. Providers may
    /// clamp to their own supported range. Component default: 0.667.
    #[arg(long)]
    variation: Option<f32>,

    /// Seed for reproducible output. Same seed + same text + same
    /// options + same provider = same audio.
    #[arg(long)]
    seed: Option<u64>,

    /// Voice-selection hint. Omit → component default
    /// (`piper-voice`, resolving to
    /// <model-dir>/piper-voice/{model.onnx,config.json}).
    #[arg(long)]
    voice: Option<String>,

    /// Language / locale hint for the phonemizer. Omit →
    /// component default (`en-us`, matching the vendored
    /// en_US-lessac-medium fixture).
    #[arg(long)]
    language: Option<String>,

    /// Write the synthesised WAV to this path. Optional — if omitted
    /// the run only prints a summary to stdout.
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let default_component = PathBuf::from("dist/piper.static-table.wasm");
    let component = args.component.clone().unwrap_or(default_component);
    let default_model_dir = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("git/cognition-models"))
        .unwrap_or_else(|| PathBuf::from("cognition-models"));
    let model_dir = args.model_dir.clone().unwrap_or(default_model_dir);

    println!("mode:        composed (wasmos-linked)");
    println!("component:   {}", component.display());
    println!("model-dir:   {}", model_dir.display());
    println!("text:        {:?}", args.text);
    if let Some(s) = args.speed {
        println!("speed:       {s}");
    }
    if let Some(v) = args.variation {
        println!("variation:   {v}");
    }
    if let Some(seed) = args.seed {
        println!("seed:        {seed}");
    }
    if let Some(ref voice) = args.voice {
        println!("voice:       {voice}");
    }
    if let Some(ref lang) = args.language {
        println!("language:    {lang}");
    }

    // Fire the resolver-side manifest-parse smoke on the composed
    // artifact — proves wasmos-runtime can read our
    // `wasmos-provider-manifest` custom section.
    match std::fs::read(&component) {
        Ok(bytes) => match parse_provider_manifest(&bytes) {
            Ok(m) => println!(
                "manifest:    provider='{}' provides={:?} requires={:?} priority={}",
                m.name, m.provides, m.requires, m.priority
            ),
            Err(e) => println!("manifest:    (not present or unparseable — {e})"),
        },
        Err(e) => println!("manifest:    (couldn't read component bytes — {e})"),
    }

    let req = SynthesizeRequest {
        component_wasm: component,
        model_dir,
        text: args.text,
        speed: args.speed,
        variation: args.variation,
        seed: args.seed,
        voice: args.voice,
        language: args.language,
        // CLI is non-cancellable — hitting Ctrl-C kills the
        // process before the wasmtime call returns anyway; wiring
        // a signal-handler-backed CancelProbe here would be dead
        // weight. Library callers use synthesize_cancellable.
        cancel: None,
    };
    let result = run_synthesize(&req).context("running synthesize()")?;

    println!(
        "\nsample-rate: {} Hz  channels: {}  samples: {}  frames: {}",
        result.sample_rate,
        result.channels,
        result.sample_count(),
        result.frame_count(),
    );
    println!(
        "duration:    {:.3}s  inference: {:.3}s  rtf: {:.2}x",
        result.duration_seconds(),
        result.inference_seconds,
        if result.duration_seconds() > 0.0 {
            result.inference_seconds / result.duration_seconds()
        } else {
            0.0
        }
    );

    if let Some(out) = args.out {
        write_wav_to(&out, &result).with_context(|| format!("writing {}", out.display()))?;
        println!("wrote:       {}", out.display());
    }

    Ok(())
}
