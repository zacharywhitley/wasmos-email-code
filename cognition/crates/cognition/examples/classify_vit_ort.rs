//! End-to-end example — `cognition::classify()` driving the
//! ViT image-classification guest via
//! [`cognition_vit_runner::Runner`].
//!
//! Fourth in the Track A backend-wire-up series.  The vit-
//! runner exposes a native `Runner::classify(pixel_data, h,
//! w, top_k) -> Vec<ClassScore>` that wraps cleanly behind
//! the [`ImageClassifier`] trait.  The runner itself owns
//! the wasmtime + `host:onnx-runtime` wiring; nothing here
//! reaches for wasmtime directly.
//!
//! # Requirements
//!
//! - A ViT guest wasm — either the mock
//!   (`cognition-vit-component.wasm`) or the real ORT-backed
//!   (`cognition-vit-component-ort.wasm`).  Build via the
//!   workspace `scripts/build-image-classification-vit-*`
//!   recipes.
//! - For the ORT guest: a `model.onnx` file inside the
//!   `--model-dir` (host preopens it on the guest's
//!   `wasi:filesystem`).
//! - An input image (JPG / PNG / WebP).  The runner takes
//!   already-decoded pixel bytes; the example decodes,
//!   resizes to 224×224 (standard ViT input), and normalizes
//!   to `[0.0, 1.0]` mean-subtracted floats.
//!
//! # Run
//!
//!     cargo run --example classify_vit_ort -p cognition --release -- \\
//!       --component-wasm dist/image-classification.vit.wasm \\
//!       --model-dir      cognition-models/vit-base-patch16-224 \\
//!       --image          path/to/photo.jpg \\
//!       [--top-k 5]

use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use cognition::{classify, ImageClassifier};
use cognition_vision::{Classification, ClassificationList, Image, PixelFormat};
use cognition_vit_runner::Runner;

/// [`ImageClassifier`] adapter that wraps
/// [`cognition_vit_runner::Runner`].
///
/// The runner owns the wasm component + engine + linker at
/// construction; every classify() call spins up a fresh
/// `Store` (per the runner's own docstring — a follow-on can
/// cache InstancePre for per-call amortisation).
///
/// This adapter also owns the RESIZE decision: cognition's
/// `Image` record carries decoded pixels at their native
/// resolution, but the ViT guest expects a fixed 224×224
/// tensor.  We resize + normalize on the way in.  A follow-
/// on host-side "already-preprocessed pixels" fast path
/// removes the double normalize when a caller pre-processes.
#[derive(Debug)]
struct VitClassifier {
    runner: Runner,
    input_side: u32,
}

impl VitClassifier {
    fn new(component_wasm: PathBuf, model_dir: PathBuf, input_side: u32) -> Result<Self> {
        let runner = Runner::from_file(&component_wasm)
            .with_context(|| format!("load ViT guest {}", component_wasm.display()))?
            .with_model_dir(model_dir);
        Ok(Self {
            runner,
            input_side,
        })
    }
}

impl ImageClassifier for VitClassifier {
    fn classify(
        &self,
        image: &Image,
        _model: &str,
        top_k: u32,
        _score_threshold: f32,
    ) -> Result<ClassificationList, String> {
        let pixels = preprocess(image, self.input_side)
            .map_err(|e| format!("preprocess: {e}"))?;
        let started = Instant::now();
        let scores = self
            .runner
            .classify(pixels, self.input_side, self.input_side, Some(top_k))
            .map_err(|e| format!("vit-runner classify: {e:#}"))?;
        eprintln!(
            "classify via vit-runner: {} scores in {:.1} ms",
            scores.len(),
            started.elapsed().as_secs_f64() * 1000.0,
        );
        let classifications = scores
            .into_iter()
            .map(|s| Classification {
                class_id: s.label_id,
                label: String::new(),
                score: s.score,
            })
            .collect();
        Ok(ClassificationList { classifications })
    }
}

/// Bilinear resize + `pixel / 255` normalize.  Same
/// preprocessing every ViT-224 checkpoint expects
/// (mean/std pass-through — the ORT guest applies its own
/// normalization internally if the model bakes it in).
///
/// Returns a `[input_side * input_side * 3]` NHWC f32 vector
/// (matching the runner's declared layout — its docstring
/// says `height * width * 3` floats, layout implicit).
fn preprocess(image: &Image, input_side: u32) -> Result<Vec<f32>> {
    let rgb = to_rgb8(image)?;
    let src_w = image.width;
    let src_h = image.height;
    if src_w == 0 || src_h == 0 {
        return Err(anyhow!("image has zero width or height"));
    }
    let sw = src_w as f32;
    let sh = src_h as f32;
    let dw = input_side as f32;
    let mut out = Vec::with_capacity((input_side * input_side * 3) as usize);
    for dy in 0..input_side {
        let sy = (dy as f32 + 0.5) * sh / dw - 0.5;
        let sy0 = sy.floor().max(0.0) as u32;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let wy = (sy - sy0 as f32).clamp(0.0, 1.0);
        for dx in 0..input_side {
            let sx = (dx as f32 + 0.5) * sw / dw - 0.5;
            let sx0 = sx.floor().max(0.0) as u32;
            let sx1 = (sx0 + 1).min(src_w - 1);
            let wx = (sx - sx0 as f32).clamp(0.0, 1.0);
            for c in 0..3 {
                let p00 = rgb[((sy0 * src_w + sx0) * 3 + c) as usize] as f32;
                let p01 = rgb[((sy0 * src_w + sx1) * 3 + c) as usize] as f32;
                let p10 = rgb[((sy1 * src_w + sx0) * 3 + c) as usize] as f32;
                let p11 = rgb[((sy1 * src_w + sx1) * 3 + c) as usize] as f32;
                let top = p00 * (1.0 - wx) + p01 * wx;
                let bot = p10 * (1.0 - wx) + p11 * wx;
                let px = top * (1.0 - wy) + bot * wy;
                out.push(px / 255.0);
            }
        }
    }
    Ok(out)
}

fn to_rgb8(image: &Image) -> Result<Vec<u8>> {
    let expected = (image.width as usize) * (image.height as usize);
    match image.format {
        PixelFormat::Rgb8 => {
            if image.data.len() != expected * 3 {
                return Err(anyhow!("rgb8 data length mismatch"));
            }
            Ok(image.data.clone())
        }
        PixelFormat::Rgba8 => {
            if image.data.len() != expected * 4 {
                return Err(anyhow!("rgba8 data length mismatch"));
            }
            let mut out = Vec::with_capacity(expected * 3);
            for chunk in image.data.chunks_exact(4) {
                out.extend_from_slice(&chunk[..3]);
            }
            Ok(out)
        }
        PixelFormat::Bgr8 => {
            if image.data.len() != expected * 3 {
                return Err(anyhow!("bgr8 data length mismatch"));
            }
            let mut out = Vec::with_capacity(expected * 3);
            for chunk in image.data.chunks_exact(3) {
                out.extend_from_slice(&[chunk[2], chunk[1], chunk[0]]);
            }
            Ok(out)
        }
        PixelFormat::Gray8 => {
            if image.data.len() != expected {
                return Err(anyhow!("gray8 data length mismatch"));
            }
            let mut out = Vec::with_capacity(expected * 3);
            for &g in &image.data {
                out.extend_from_slice(&[g, g, g]);
            }
            Ok(out)
        }
        PixelFormat::Gray16 => Err(anyhow!("gray16 input not supported")),
        _ => Err(anyhow!("unsupported pixel format: {:?}", image.format)),
    }
}

// ─── CLI ────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;

    let dyn_img = ::image::ImageReader::open(&args.image)
        .with_context(|| format!("open {}", args.image.display()))?
        .decode()
        .with_context(|| format!("decode {}", args.image.display()))?
        .to_rgb8();
    let (w, h) = dyn_img.dimensions();
    let image = Image::new(w, h, PixelFormat::Rgb8, dyn_img.into_raw())
        .map_err(|e| anyhow!("cognition_vision::Image::new: {e:?}"))?;
    eprintln!("loaded image: {w}x{h} rgb8");

    let backend = Arc::new(
        VitClassifier::new(
            args.component_wasm,
            args.model_dir,
            args.input_side.unwrap_or(224),
        )
        .context("build VitClassifier")?,
    );

    let mut builder = classify().backend(backend).image(image);
    if let Some(m) = args.model {
        builder = builder.model(m);
    }
    if let Some(k) = args.top_k {
        builder = builder.top_k(k);
    }

    let result = builder.run().await?;
    println!("--- classifications ---");
    println!("count: {}", result.classifications.len());
    for (i, c) in result.classifications.iter().enumerate() {
        println!(
            "  [{i}] class_id={} score={:.4} label={:?}",
            c.class_id, c.score, c.label
        );
    }
    Ok(())
}

struct CliArgs {
    component_wasm: PathBuf,
    model_dir: PathBuf,
    image: PathBuf,
    model: Option<String>,
    top_k: Option<u32>,
    input_side: Option<u32>,
}

fn parse_args() -> Result<CliArgs> {
    let mut it = env::args().skip(1);
    let mut component_wasm: Option<PathBuf> = None;
    let mut model_dir: Option<PathBuf> = None;
    let mut image: Option<PathBuf> = None;
    let mut model: Option<String> = None;
    let mut top_k: Option<u32> = None;
    let mut input_side: Option<u32> = None;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--component-wasm" => {
                component_wasm = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| anyhow!("--component-wasm requires a path"))?,
                ))
            }
            "--model-dir" => {
                model_dir = Some(PathBuf::from(
                    it.next().ok_or_else(|| anyhow!("--model-dir requires a path"))?,
                ))
            }
            "--image" => {
                image = Some(PathBuf::from(
                    it.next().ok_or_else(|| anyhow!("--image requires a path"))?,
                ))
            }
            "--model" => model = it.next(),
            "--top-k" => {
                top_k = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--top-k requires a value"))?
                        .parse()
                        .context("parse --top-k")?,
                )
            }
            "--input-side" => {
                input_side = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--input-side requires a value"))?
                        .parse()
                        .context("parse --input-side")?,
                )
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown arg: {other}")),
        }
    }
    Ok(CliArgs {
        component_wasm: component_wasm
            .ok_or_else(|| anyhow!("--component-wasm is required"))?,
        model_dir: model_dir.ok_or_else(|| anyhow!("--model-dir is required"))?,
        image: image.ok_or_else(|| anyhow!("--image is required"))?,
        model,
        top_k,
        input_side,
    })
}

fn print_help() {
    eprintln!(
        "classify_vit_ort — cognition::classify() driving cognition-vit-runner

USAGE:
    classify_vit_ort --component-wasm <path> --model-dir <path>
                     --image <path>
                     [--model <name>] [--top-k <u32>] [--input-side <u32>]

OPTIONS:
    --component-wasm      Composed ViT image-classify wasm binary.
    --model-dir           Model dir (host preopens on wasi:filesystem).
    --image               Input image (JPG / PNG / WebP).
    --model               Model coordinate for the resulting labels.
    --top-k               Top-K count returned (backend default: 5).
    --input-side          Target square-image side length (default: 224).
    -h, --help            Show this help.

BUILD:
    cargo build --example classify_vit_ort -p cognition --release"
    );
}
