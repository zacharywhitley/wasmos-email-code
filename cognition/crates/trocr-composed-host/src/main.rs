//! trocr-composed-host — Path A wasmos-linked embedder CLI for
//! `dist/trocr-ort.wasm`.
//!
//! Argument shape mirrors whisper-composed-host verbatim except the
//! I/O direction (image in / text out vs audio in / text out).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};

use trocr_composed_host::{run_recognize_text, ImageFormat, RecognizeRequest};

#[derive(Parser, Debug)]
#[command(
    name = "trocr-composed-host",
    about = "Wasmos-runtime-driven embedder for the composed trocr component (Path A)"
)]
struct Args {
    /// Path to the composed trocr wasm.  Default is
    /// `dist/trocr-ort.wasm` — the artifact
    /// `scripts/compose-hf.sh` (or the trocr-specific wrapper)
    /// produces.
    #[arg(long, default_value = "dist/trocr-ort.wasm")]
    component: PathBuf,

    /// Parent directory holding `trocr-encoder/` + `trocr-decoder/`
    /// bundles.  Preopened at `/models` inside the wasi ctx.
    #[arg(long)]
    model_dir: PathBuf,

    /// Path to an image file to recognize.  The composed component
    /// decodes internally via the guest's `image` crate feature
    /// set (JPEG/PNG/WebP for TrOCR today).
    #[arg(long)]
    image: PathBuf,

    /// Image format override.  Auto-detects from the file extension
    /// when omitted (`.jpg`/`.jpeg` → jpeg, `.png` → png, `.webp` →
    /// webp).  Pass explicitly to force a specific decoder.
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

    let req = RecognizeRequest {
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

    let result = run_recognize_text(&req).context("run_recognize_text")?;

    eprintln!(
        "inference:   {:.3}s ({} chars)",
        result.inference_seconds,
        result.text.len(),
    );
    println!("{}", result.text);

    Ok(())
}

/// Guess an image format from a file extension.  Returns `None` if
/// the extension isn't in the recognized set — caller then requires
/// an explicit `--format`.
fn detect_format_by_extension(path: &std::path::Path) -> Option<ImageFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "png" => Some(ImageFormat::Png),
        "webp" => Some(ImageFormat::Webp),
        // tiff + pdf intentionally not autodetected — the composed
        // guest's vision.detect entry doesn't accept them.  Callers
        // with those formats should rasterize per-page upstream.
        _ => None,
    }
}
