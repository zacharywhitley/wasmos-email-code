//! text-detect-composed-host — CLI runner for the composed
//! text-detect artifact.  Prints one line per detected text
//! region (`<x> <y> <w> <h>  <confidence>`).  Labels are always
//! empty on the text-detect standalone path — a downstream
//! recognizer (trocr / tesseract) fills them in when composed
//! into the full ocr-pipeline.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};

use text_detect_composed_host::{run_detect, DetectRequest, ImageFormat};

#[derive(Parser, Debug)]
#[command(
    name = "text-detect-composed-host",
    about = "Wasmos-runtime-driven embedder for the composed text-detect artifact (Path A)"
)]
struct Args {
    /// Path to the composed text-detect wasm.  Default is
    /// `dist/text-detect-ort.wasm` — the artifact
    /// `scripts/compose-text-detect-ort.sh` produces from
    /// text-detect-component + inference-provider-ort.
    #[arg(long, default_value = "dist/text-detect-ort.wasm")]
    component: PathBuf,

    /// Parent directory holding the model bundle at `craft/`
    /// (`craft/model.onnx`, plus optional
    /// `craft/preprocessor_config.json`).  Preopened at `/models`
    /// inside the wasi ctx.
    #[arg(long)]
    model_dir: PathBuf,

    /// Path to an image file.  The composed guest decodes it
    /// internally.
    #[arg(long)]
    image: PathBuf,

    /// Image format override.  Auto-detected from extension when
    /// absent (`.jpg`/`.jpeg` → jpeg, `.png` → png, `.webp` → webp).
    #[arg(long, value_enum)]
    format: Option<CliImageFormat>,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
#[clap(rename_all = "lowercase")]
enum CliImageFormat {
    Jpeg,
    Png,
    Webp,
}

impl From<CliImageFormat> for ImageFormat {
    fn from(f: CliImageFormat) -> Self {
        match f {
            CliImageFormat::Jpeg => ImageFormat::Jpeg,
            CliImageFormat::Png => ImageFormat::Png,
            CliImageFormat::Webp => ImageFormat::Webp,
        }
    }
}

fn main() -> Result<()> {
    let args = Args::parse();

    let image_bytes = std::fs::read(&args.image)
        .with_context(|| format!("reading {}", args.image.display()))?;
    let image_format = args
        .format
        .map(ImageFormat::from)
        .or_else(|| detect_format_by_extension(&args.image))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "couldn't detect image format from {}; pass --format explicitly",
                args.image.display()
            )
        })?;

    let req = DetectRequest {
        component_wasm: args.component.clone(),
        model_dir: args.model_dir.clone(),
        image_bytes,
        image_format,
        cancel: None,
    };

    eprintln!("mode:        composed (wasmos-linked)");
    eprintln!("component:   {}", args.component.display());
    eprintln!("model-dir:   {}", args.model_dir.display());
    eprintln!(
        "image:       {} ({} bytes, {:?})",
        args.image.display(),
        req.image_bytes.len(),
        req.image_format,
    );

    let result = run_detect(&req).context("run_detect")?;

    eprintln!(
        "inference:   {:.3}s ({} regions)",
        result.inference_seconds,
        result.regions.len(),
    );

    // One line per region.  Text-detect emits empty labels;
    // callers who want text run this crate against a compose
    // that plugs in a recognizer (i.e. use ocr-pipeline-composed-
    // host instead).  Format matches ocr-pipeline-composed-host's
    // output for grepping symmetry.
    for r in &result.regions {
        println!(
            "{:5.1} {:5.1} {:5.1} {:5.1}  {:.4}  {:?}",
            r.x, r.y, r.width, r.height, r.confidence, r.label,
        );
    }

    Ok(())
}

fn detect_format_by_extension(path: &std::path::Path) -> Option<ImageFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "png" => Some(ImageFormat::Png),
        "webp" => Some(ImageFormat::Webp),
        _ => None,
    }
}
