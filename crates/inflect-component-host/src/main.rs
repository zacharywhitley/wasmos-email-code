// Milestone 5 reference driver CLI for the Inflect component. Loads
// inflect_component.wasm with wasmtime, wires the tegmentum:ai/inference
// import (backed by ort) plus the temporary tegmentum:inflect/phonemizer
// import (backed by a Node subprocess), invokes synthesize(), and writes
// a WAV.
//
// See docs/milestone-4-plan.md §10 for the intended developer loop.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use inflect_component_host::{run_synthesize, write_wav_to, SynthesisRequest};

#[derive(Parser, Debug)]
#[command(
    name = "inflect-component-host",
    about = "Reference driver for the Inflect TTS component"
)]
struct Args {
    /// Path to the built inflect_component.wasm.
    #[arg(long)]
    component: PathBuf,

    /// Path to a directory containing encoder.onnx, decoder.onnx, and
    /// config.json — matching the layout in inflect-tts/inference-nodejs/models/nano/.
    #[arg(long)]
    model_dir: PathBuf,

    /// Text to synthesize.
    #[arg(long)]
    text: String,

    /// Passed through to SynthesisOptions.seed. Defaults to 0 to match the
    /// component's own default; the baseline compare uses 7.
    #[arg(long)]
    seed: Option<u64>,

    /// Passed through to SynthesisOptions.speed.
    #[arg(long)]
    speed: Option<f32>,

    /// Passed through to SynthesisOptions.variation.
    #[arg(long)]
    variation: Option<f32>,

    /// Where to write the resulting WAV.
    #[arg(long)]
    output: PathBuf,
}

fn main() -> Result<()> {
    let args = Args::parse();

    println!("component:   {}", args.component.display());
    println!("model-dir:   {}", args.model_dir.display());

    let request = SynthesisRequest {
        component_wasm: args.component.clone(),
        model_dir: args.model_dir.clone(),
        text: args.text.clone(),
        speed: args.speed,
        variation: args.variation,
        seed: args.seed,
    };

    let result = run_synthesize(&request).context("run_synthesize")?;
    write_wav_to(&args.output, &result.wav_bytes)?;

    println!(
        "Wrote {} at {} Hz ({} samples, {} channel(s))",
        args.output.display(),
        result.sample_rate,
        result.samples.len(),
        result.channels,
    );
    println!("Inference took {:.2}s", result.inference_seconds);
    println!("MD5 {}", result.wav_md5_hex);
    Ok(())
}
