// CLI for the Path A wasmos-linked embedder. Argument shape
// inherited from the retired `inflect-component-wasmos-host`, minus
// the `--partial` toggle (this crate is composed-only — Path A's
// whole point is exercising the wasmos linker on the composed
// artifact).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use inflect_component_wasmos_linked::{
    parse_provider_manifest, run_synthesize, write_wav_to, SynthesisRequest,
};

#[derive(Parser, Debug)]
#[command(
    name = "inflect-component-wasmos-linked",
    about = "Wasmos-runtime-driven embedder for the composed Inflect component (Path A)"
)]
struct Args {
    /// Path to the composed Inflect wasm. Default is
    /// target/wasm32-wasip1/release/inflect.composed.wasm — the full
    /// composition scripts/compose.sh produces.
    #[arg(long)]
    component: Option<PathBuf>,

    /// Directory containing encoder.onnx, decoder.onnx, and config.json —
    /// same layout every other cognition host takes.
    #[arg(long)]
    model_dir: PathBuf,

    #[arg(long)]
    text: String,

    #[arg(long)]
    seed: Option<u64>,

    #[arg(long)]
    speed: Option<f32>,

    #[arg(long)]
    variation: Option<f32>,

    #[arg(long)]
    output: PathBuf,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let default_component = PathBuf::from("target/wasm32-wasip1/release/inflect.composed.wasm");
    let component = args.component.clone().unwrap_or(default_component);

    println!("mode:        composed (wasmos-linked)");
    println!("component:   {}", component.display());
    println!("model-dir:   {}", args.model_dir.display());

    // Fire the resolver-side manifest-parse smoke test on the composed
    // artifact — proves wasmos-runtime can read our
    // `wasmos-provider-manifest` custom section even though we don't
    // route through `resolve_from_wasms` at runtime.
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

    let request = SynthesisRequest {
        component_wasm: component,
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
