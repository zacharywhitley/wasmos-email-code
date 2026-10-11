// CLI for the wasmos-linked segment runner.  Argument shape
// mirrors `detect-component-wasmos-linked`'s CLI: `--component`
// (path to composed wasm), `--model-dir` (host preopen), `--image`
// + capability-specific knobs.
//
// The composed segment guest imports `host:onnx-runtime` +
// `host:artifact-service`; this CLI wires them from an
// FS-rooted backend at `--model-dir` and invokes
// `tegmentum:ai/segment#segment`.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use segment_component_wasmos_linked::{
    host::MaskFormat, parse_prompt_spec, parse_provider_manifest, run_segment, write_json_to,
    SegmentRequest,
};

#[derive(Parser, Debug)]
#[command(
    name = "segment-component-wasmos-linked",
    about = "Wasmos-runtime-driven embedder for the composed Segment component"
)]
struct Args {
    /// Path to the composed Segment wasm.
    #[arg(long)]
    component: Option<PathBuf>,

    /// Directory containing model.onnx + any label / config files.
    /// Preopened read-only at `/models/segment` inside the guest.
    #[arg(long)]
    model_dir: PathBuf,

    /// Input image (jpg / jpeg / png / webp).
    #[arg(long)]
    image: PathBuf,

    /// Optional prompt (repeatable).  Grammar:
    ///   point:x,y[,positive]
    ///   box:x,y,w,h
    ///   grid:N
    #[arg(long = "prompt")]
    prompts: Vec<String>,

    /// Requested mask format on the way out (bitmap / rle / polygon
    /// / tensor).  Runner default matches the WIT: bitmap.
    #[arg(long, default_value = "bitmap")]
    mask_format: String,

    /// Optional score threshold (masks below are dropped).
    #[arg(long)]
    score_threshold: Option<f32>,

    /// Write per-mask JSON to this path.  Omitted → stdout summary
    /// only.
    #[arg(long)]
    output: Option<PathBuf>,
}

fn parse_mask_format(s: &str) -> Result<MaskFormat> {
    Ok(match s {
        "bitmap" => MaskFormat::Bitmap,
        "rle" => MaskFormat::Rle,
        "polygon" => MaskFormat::Polygon,
        "tensor" => MaskFormat::Tensor,
        other => anyhow::bail!(
            "unrecognised mask-format {other:?}; expected one of bitmap, rle, polygon, tensor"
        ),
    })
}

fn main() -> Result<()> {
    let args = Args::parse();

    let default_component = PathBuf::from("target/wasm32-wasip1/release/segment.composed.wasm");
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

    let mut prompts = Vec::with_capacity(args.prompts.len());
    for spec in &args.prompts {
        prompts.push(parse_prompt_spec(spec)?);
    }
    let mask_format = parse_mask_format(&args.mask_format)?;

    let request = SegmentRequest {
        component_wasm: component,
        model_dir: args.model_dir.clone(),
        image_path: args.image.clone(),
        prompts,
        mask_format: Some(mask_format),
        score_threshold: args.score_threshold,
    };

    let result = run_segment(&request).context("run_segment")?;

    println!(
        "Image {}x{}, {} masks, inference {:.2}s",
        result.image_width,
        result.image_height,
        result.masks.len(),
        result.inference_seconds
    );
    for (i, m) in result.masks.iter().enumerate() {
        let label = m.label.as_deref().unwrap_or("");
        let score = m.score.unwrap_or(0.0);
        println!(
            "  #{i:03}  label={label:<20} score={score:.4}  {}x{} enc={}",
            m.width, m.height, m.encoding
        );
    }

    if let Some(out) = args.output.as_ref() {
        write_json_to(out, &result)?;
        println!("Wrote {}", out.display());
    }
    Ok(())
}
