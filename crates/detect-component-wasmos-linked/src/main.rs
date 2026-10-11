// CLI for the Path A wasmos-linked Detect embedder. Argument shape
// inherited from the retired `detect-component-wasmos-host`; this
// crate loads the FULL composed artifact (`detect.composed.wasm`)
// rather than the plain semantic component.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use detect_component_wasmos_linked::{
    parse_provider_manifest, run_detect, write_json_to, DetectRequest,
};

#[derive(Parser, Debug)]
#[command(
    name = "detect-component-wasmos-linked",
    about = "Wasmos-runtime-driven embedder for the composed Detect component (Path A)"
)]
struct Args {
    /// Path to the composed Detect wasm. Default is
    /// target/wasm32-wasip1/release/detect.composed.wasm — the full
    /// composition scripts/compose.sh produces.
    #[arg(long)]
    component: Option<PathBuf>,

    /// Directory containing model.onnx and labels.json.
    #[arg(long)]
    model_dir: PathBuf,

    /// Path to the input image (jpg, jpeg, png, webp).
    #[arg(long)]
    image: PathBuf,

    /// Discard detections below this per-class confidence. Range
    /// [0.0, 1.0]. Component default: 0.25.
    #[arg(long)]
    confidence: Option<f32>,

    /// IoU threshold for per-class NMS. Range [0.0, 1.0]. Component
    /// default: 0.7.
    #[arg(long)]
    iou: Option<f32>,

    /// Cap the number of returned detections. Component default: 300.
    #[arg(long)]
    max_detections: Option<u32>,

    /// Write the detection list to this JSON file. Optional — if
    /// omitted the run only prints a summary to stdout.
    #[arg(long)]
    output: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let default_component = PathBuf::from("target/wasm32-wasip1/release/detect.composed.wasm");
    let component = args.component.clone().unwrap_or(default_component);

    println!("mode:        composed (wasmos-linked)");
    println!("component:   {}", component.display());
    println!("model-dir:   {}", args.model_dir.display());
    println!("image:       {}", args.image.display());

    // Fire the resolver-side manifest-parse smoke test on the
    // composed artifact — proves wasmos-runtime can read our
    // `wasmos-provider-manifest` custom section even though we
    // don't route through `resolve_from_wasms` at runtime.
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

    let request = DetectRequest {
        component_wasm: component,
        model_dir: args.model_dir.clone(),
        image_path: args.image.clone(),
        confidence: args.confidence,
        iou: args.iou,
        max_detections: args.max_detections,
    };

    let result = run_detect(&request).context("run_detect")?;

    println!(
        "Image {}x{}, {} detections, inference {:.2}s",
        result.image_width,
        result.image_height,
        result.detections.len(),
        result.inference_seconds
    );
    for d in &result.detections {
        println!(
            "  {:14} conf={:.4}  xyxy=[{:.1},{:.1},{:.1},{:.1}]",
            d.label,
            d.confidence,
            d.pixel_x,
            d.pixel_y,
            d.pixel_x + d.pixel_width,
            d.pixel_y + d.pixel_height,
        );
    }

    if let Some(out) = args.output.as_ref() {
        write_json_to(out, &result)?;
        println!("Wrote {}", out.display());
    }
    Ok(())
}
