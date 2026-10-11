// CLI for the wasmos-linked optical-flow runner.  Two-frame
// variant: `--frame-a` + `--frame-b` plus RAFT's `--iterations`
// knob (defaults to the WIT-declared 12).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use flow_component_wasmos_linked::{
    parse_provider_manifest, run_flow, write_json_to, FlowRequest,
};

#[derive(Parser, Debug)]
#[command(
    name = "flow-component-wasmos-linked",
    about = "Wasmos-runtime-driven embedder for the composed Flow component"
)]
struct Args {
    #[arg(long)]
    component: Option<PathBuf>,

    #[arg(long)]
    model_dir: PathBuf,

    #[arg(long)]
    frame_a: PathBuf,

    #[arg(long)]
    frame_b: PathBuf,

    /// Number of iterative-refinement steps for RAFT-family models.
    /// WIT default: 12.
    #[arg(long)]
    iterations: Option<u32>,

    #[arg(long)]
    output: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let default_component = PathBuf::from("target/wasm32-wasip1/release/flow.composed.wasm");
    let component = args.component.clone().unwrap_or(default_component);

    println!("mode:        composed (wasmos-linked)");
    println!("component:   {}", component.display());
    println!("model-dir:   {}", args.model_dir.display());
    println!("frame-a:     {}", args.frame_a.display());
    println!("frame-b:     {}", args.frame_b.display());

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

    let request = FlowRequest {
        component_wasm: component,
        model_dir: args.model_dir.clone(),
        frame_a_path: args.frame_a.clone(),
        frame_b_path: args.frame_b.clone(),
        iterations: args.iterations,
    };

    let result = run_flow(&request).context("run_flow")?;

    println!(
        "Image {}x{}, flow {}x{} inference {:.2}s",
        result.image_width,
        result.image_height,
        result.flow.width,
        result.flow.height,
        result.inference_seconds
    );

    if let Some(out) = args.output.as_ref() {
        write_json_to(out, &result)?;
        println!("Wrote {}", out.display());
    }
    Ok(())
}
