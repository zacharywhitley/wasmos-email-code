// CLI for the wasmos-linked depth runner.  Argument shape mirrors
// detect-component-wasmos-linked's; capability-specific knob is
// `--scale` (depth-scale enum from `wit/estimate.wit`).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use depth_component_wasmos_linked::{
    parse_depth_scale, parse_provider_manifest, run_depth, write_json_to, DepthRequest,
};

#[derive(Parser, Debug)]
#[command(
    name = "depth-component-wasmos-linked",
    about = "Wasmos-runtime-driven embedder for the composed Depth component"
)]
struct Args {
    #[arg(long)]
    component: Option<PathBuf>,

    #[arg(long)]
    model_dir: PathBuf,

    #[arg(long)]
    image: PathBuf,

    /// Depth-scale hint (meters / normalized / raw).  Runner passes
    /// this straight through as `estimate-options.scale`; the guest
    /// decides whether to honour it or emit its native scale.
    #[arg(long)]
    scale: Option<String>,

    #[arg(long)]
    output: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let default_component = PathBuf::from("target/wasm32-wasip1/release/depth.composed.wasm");
    let component = args.component.clone().unwrap_or(default_component);

    println!("mode:        composed (wasmos-linked)");
    println!("component:   {}", component.display());
    println!("model-dir:   {}", args.model_dir.display());
    println!("image:       {}", args.image.display());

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

    let scale = args
        .scale
        .as_deref()
        .map(parse_depth_scale)
        .transpose()?;

    let request = DepthRequest {
        component_wasm: component,
        model_dir: args.model_dir.clone(),
        image_path: args.image.clone(),
        scale,
    };

    let result = run_depth(&request).context("run_depth")?;

    println!(
        "Image {}x{}, depth {}x{} scale={} inference {:.2}s",
        result.image_width,
        result.image_height,
        result.depth.width,
        result.depth.height,
        result.depth.scale,
        result.inference_seconds
    );

    if let Some(out) = args.output.as_ref() {
        write_json_to(out, &result)?;
        println!("Wrote {}", out.display());
    }
    Ok(())
}
