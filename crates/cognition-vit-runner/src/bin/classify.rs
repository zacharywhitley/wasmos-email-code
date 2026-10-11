//! `cognition-vit-classify` — bench-friendly CLI driver over
//! [`cognition_vit_runner::Runner`].  Mirrors the CLI shape of
//! `ocr-pipeline-composed-host` / `whisper-composed-host` /
//! `cognition-gliner-predict` so the cooled bench helper
//! (`scripts/bench-ort-ep-cooled.sh`) can drive it with the
//! same conventions.
//!
//! Emits `inference:   N.NNNs (top_k=K)` on stdout so the
//! helper's grep pattern hits.  Also emits the classifications
//! after the timing line for eyeball verification.
//!
//! Usage:
//!   cognition-vit-classify \
//!     --component dist/image-classification.vit.wasm \
//!     --model-dir /path/to/google-vit-base-patch16-224 \
//!     --image /path/to/photo.jpg \
//!     [--top-k 5] [--execution-provider cpu|coreml|web-gpu]
//!
//! The runner reads `model.onnx` from `--model-dir` (preopened
//! on the guest's wasi:filesystem).  For quantization sweeps,
//! stage per-precision bundles under different model-dirs +
//! swap `model.onnx` to the corresponding
//! `onnx/model_<variant>.onnx` sibling.  Same convention
//! `cognition-hf plan --quantization` uses.

use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use cognition_vit_runner::Runner;

struct Args {
    component: PathBuf,
    model_dir: PathBuf,
    image: PathBuf,
    top_k: Option<u32>,
    execution_provider: String,
    input_side: u32,
}

fn parse() -> Result<Args> {
    let mut it = env::args().skip(1);
    let mut component = None;
    let mut model_dir = None;
    let mut image = None;
    let mut top_k = None;
    let mut execution_provider = "cpu".to_string();
    let mut input_side: u32 = 224;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--component" => {
                component = Some(PathBuf::from(
                    it.next().ok_or_else(|| anyhow!("--component needs a value"))?,
                ))
            }
            "--model-dir" => {
                model_dir = Some(PathBuf::from(
                    it.next().ok_or_else(|| anyhow!("--model-dir needs a value"))?,
                ))
            }
            "--image" => {
                image = Some(PathBuf::from(
                    it.next().ok_or_else(|| anyhow!("--image needs a value"))?,
                ))
            }
            "--top-k" => {
                let s = it.next().ok_or_else(|| anyhow!("--top-k needs a value"))?;
                top_k = Some(s.parse().with_context(|| format!("parse --top-k {s:?}"))?);
            }
            "--execution-provider" => {
                execution_provider = it
                    .next()
                    .ok_or_else(|| anyhow!("--execution-provider needs a value"))?;
            }
            "--input-side" => {
                let s = it
                    .next()
                    .ok_or_else(|| anyhow!("--input-side needs a value"))?;
                input_side = s
                    .parse()
                    .with_context(|| format!("parse --input-side {s:?}"))?;
            }
            other => anyhow::bail!("unknown flag {other:?}"),
        }
    }
    Ok(Args {
        component: component.ok_or_else(|| anyhow!("--component is required"))?,
        model_dir: model_dir.ok_or_else(|| anyhow!("--model-dir is required"))?,
        image: image.ok_or_else(|| anyhow!("--image is required"))?,
        top_k,
        execution_provider,
        input_side,
    })
}

/// Decode the image, resize to `input_side x input_side`, and
/// return NCHW-laid-out RGB f32 pixels in [0.0, 1.0] with the
/// standard ViT mean-subtract + std-divide normalization
/// (ImageNet stats).  Same pipeline as the sibling example
/// `crates/cognition/examples/classify_vit_ort.rs`.
fn preprocess(image_path: &PathBuf, side: u32) -> Result<Vec<f32>> {
    let img = image::ImageReader::open(image_path)
        .with_context(|| format!("open {}", image_path.display()))?
        .decode()
        .with_context(|| format!("decode {}", image_path.display()))?
        .to_rgb8();
    let resized = image::imageops::resize(&img, side, side, image::imageops::FilterType::Triangle);
    let (h, w) = (side as usize, side as usize);
    // NCHW: channels-first, so [C, H, W] flat.  Also apply
    // ImageNet normalization the ViT was trained on.
    let mean = [0.485_f32, 0.456, 0.406];
    let std = [0.229_f32, 0.224, 0.225];
    let mut out = vec![0.0_f32; 3 * h * w];
    for y in 0..h {
        for x in 0..w {
            let px = resized.get_pixel(x as u32, y as u32);
            for c in 0..3 {
                let v = (px.0[c] as f32 / 255.0 - mean[c]) / std[c];
                out[c * h * w + y * w + x] = v;
            }
        }
    }
    Ok(out)
}

fn main() -> ExitCode {
    let args = match parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cognition-vit-classify: {e}");
            return ExitCode::from(2);
        }
    };
    // Route EP selection through the same env-var contract the
    // rest of the runners use.
    if args.execution_provider != "cpu" {
        std::env::set_var("ORT_EP", &args.execution_provider);
        std::env::set_var("INFERENCE_PROVIDER_ORT_EP", &args.execution_provider);
    }
    let pixels = match preprocess(&args.image, args.input_side) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("preprocess: {e:#}");
            return ExitCode::from(2);
        }
    };
    let runner = match Runner::from_file(&args.component)
        .with_context(|| format!("load {}", args.component.display()))
        .and_then(|r| Ok(r.with_model_dir(&args.model_dir)))
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("runner: {e:#}");
            return ExitCode::from(2);
        }
    };
    let started = Instant::now();
    let result = runner.classify(pixels, args.input_side, args.input_side, args.top_k);
    let elapsed = started.elapsed().as_secs_f64();
    match result {
        Ok(scores) => {
            let k = args.top_k.unwrap_or(scores.len() as u32);
            println!("inference:   {:.3}s (top_k={} returned={})", elapsed, k, scores.len());
            for (i, s) in scores.iter().enumerate() {
                println!("  [{i}] label_id={} score={:.4}", s.label_id, s.score);
            }
        }
        Err(e) => {
            let _ = std::io::stdout().flush();
            eprintln!("classify failed: {e:#}");
            return ExitCode::from(3);
        }
    }
    ExitCode::SUCCESS
}
