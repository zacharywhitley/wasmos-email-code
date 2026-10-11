//! End-to-end example — `cognition::detect()` driving the
//! wasmos-linked YOLO detect stack.
//!
//! Sibling to `transcribe_whisper_cpp.rs`, but for the vision
//! side.  Wraps
//! `detect_component_wasmos_linked::run_detect` (which drives
//! `detect.composed.wasm` through
//! `wasmos_runtime_api::Runtime`) behind an
//! [`ObjectDetector`] adapter and threads it through the
//! `cognition::detect()` verb.
//!
//! # Requirements
//!
//! - A composed `detect.composed.wasm` binary.  The wasmos-
//!   linked crate ships build recipes for this — see its
//!   README + the workspace `scripts/compose-*.sh`.
//! - A YOLOv8 (or compatible) ONNX model + labels directory
//!   the composed guest expects at wasi:filesystem preopen.
//!   The wasmos-linked host preopens `--model-dir` at the
//!   canonical mount point.
//! - An input image (JPG / PNG / WebP).
//!
//! # Run
//!
//!     cargo run --example detect_wasmos_linked -p cognition --release -- \\
//!       --component-wasm dist/detect.composed.wasm \\
//!       --model-dir      cognition-models/yolov8n \\
//!       --image          path/to/photo.jpg \\
//!       [--model yolov8n] [--score-threshold 0.4] [--max-detections 32]

use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use cognition::{detect, ObjectDetector};
use cognition_vision::{
    BoundingBox, Detection, DetectionList, Image, PixelFormat,
};
use detect_component_wasmos_linked::{run_detect, DetectRequest};

/// [`ObjectDetector`] adapter that drives the composed
/// wasmos-linked detect artifact.
///
/// Owns the `component_wasm` + `model_dir` paths at
/// construction; each `detect()` call:
///
/// 1. Re-encodes the incoming `Image` (decoded RGB8/RGBA8/
///    BGR8/Gray8 pixels) as a temporary PNG on disk — the
///    wasmos-linked host expects encoded image bytes to feed
///    to `wasmos:image::decode` inside the composed guest.
///    A follow-on upgrade to the host crate accepting in-
///    memory pixel bytes directly (see comments in
///    `detect-component-wasmos-linked/src/lib.rs`) removes
///    the round-trip.
/// 2. Builds a `DetectRequest` with `confidence` +
///    `max_detections` mapped from the verb's
///    `score_threshold` + `max_detections`.
/// 3. Calls `run_detect` synchronously; the verb's async
///    surface hops the whole call onto
///    `tokio::task::spawn_blocking` via `ObjectDetector`'s
///    sync-trait dispatch machinery.
/// 4. Converts the returned `Vec<DetectionOut>` into a
///    `cognition_vision::DetectionList` — boxes in
///    normalized `[0.0, 1.0]` frame coordinates, per the
///    detect WIT signature; the pixel-space companion fields
///    the host also emits are dropped on this bridge.
#[derive(Debug)]
struct WasmosLinkedDetector {
    component_wasm: PathBuf,
    model_dir: PathBuf,
}

impl WasmosLinkedDetector {
    fn new(component_wasm: PathBuf, model_dir: PathBuf) -> Self {
        Self {
            component_wasm,
            model_dir,
        }
    }
}

impl ObjectDetector for WasmosLinkedDetector {
    fn detect(
        &self,
        image: &Image,
        _model: &str,
        score_threshold: f32,
        max_detections: u32,
    ) -> Result<DetectionList, String> {
        let tmp = write_image_to_temp_png(image)
            .map_err(|e| format!("write temp png: {e}"))?;

        let req = DetectRequest {
            component_wasm: self.component_wasm.clone(),
            model_dir: self.model_dir.clone(),
            image_path: tmp.path().to_path_buf(),
            confidence: Some(score_threshold),
            iou: None,
            max_detections: Some(max_detections),
        };
        let started = Instant::now();
        let result = run_detect(&req).map_err(|e| format!("run_detect: {e:?}"))?;
        eprintln!(
            "detect via wasmos-linked: {} detections in {:.1} ms (host-side {:.1} ms)",
            result.detections.len(),
            started.elapsed().as_secs_f64() * 1000.0,
            result.inference_seconds * 1000.0,
        );

        let detections = result
            .detections
            .into_iter()
            .map(|d| Detection {
                bbox: BoundingBox {
                    x: d.x,
                    y: d.y,
                    width: d.width,
                    height: d.height,
                    confidence: d.confidence,
                },
                class_id: 0,
                label: d.label,
                score: d.confidence,
            })
            .collect();
        Ok(DetectionList { detections })
    }
}

fn write_image_to_temp_png(image: &Image) -> Result<tempfile::NamedTempFile> {
    use image::{ImageBuffer, RgbImage, RgbaImage};

    let (w, h) = (image.width, image.height);
    let expected_len = (w as usize) * (h as usize);

    let dyn_img = match image.format {
        PixelFormat::Rgb8 => {
            if image.data.len() != expected_len * 3 {
                return Err(anyhow!("rgb8 data length mismatch"));
            }
            let buf: RgbImage =
                ImageBuffer::from_raw(w, h, image.data.clone())
                    .ok_or_else(|| anyhow!("ImageBuffer::from_raw failed for rgb8"))?;
            ::image::DynamicImage::ImageRgb8(buf)
        }
        PixelFormat::Rgba8 => {
            if image.data.len() != expected_len * 4 {
                return Err(anyhow!("rgba8 data length mismatch"));
            }
            let buf: RgbaImage =
                ImageBuffer::from_raw(w, h, image.data.clone())
                    .ok_or_else(|| anyhow!("ImageBuffer::from_raw failed for rgba8"))?;
            ::image::DynamicImage::ImageRgba8(buf)
        }
        PixelFormat::Bgr8 => {
            if image.data.len() != expected_len * 3 {
                return Err(anyhow!("bgr8 data length mismatch"));
            }
            // Swap B↔R on the fly for the image crate.
            let mut rgb = Vec::with_capacity(image.data.len());
            for chunk in image.data.chunks_exact(3) {
                rgb.push(chunk[2]);
                rgb.push(chunk[1]);
                rgb.push(chunk[0]);
            }
            let buf: RgbImage = ImageBuffer::from_raw(w, h, rgb)
                .ok_or_else(|| anyhow!("ImageBuffer::from_raw failed for bgr8"))?;
            ::image::DynamicImage::ImageRgb8(buf)
        }
        PixelFormat::Gray8 => {
            if image.data.len() != expected_len {
                return Err(anyhow!("gray8 data length mismatch"));
            }
            // Explode single channel → RGB to keep the composed guest's
            // codec happy (yolo expects RGB input).
            let mut rgb = Vec::with_capacity(image.data.len() * 3);
            for &g in &image.data {
                rgb.extend_from_slice(&[g, g, g]);
            }
            let buf: RgbImage = ImageBuffer::from_raw(w, h, rgb)
                .ok_or_else(|| anyhow!("ImageBuffer::from_raw failed for gray8"))?;
            ::image::DynamicImage::ImageRgb8(buf)
        }
        PixelFormat::Gray16 => return Err(anyhow!("gray16 input not supported")),
        _ => return Err(anyhow!("unsupported pixel format: {:?}", image.format)),
    };

    let mut tmp = tempfile::Builder::new()
        .prefix("cognition-detect-")
        .suffix(".png")
        .tempfile()
        .context("tempfile")?;
    dyn_img
        .write_to(&mut tmp.as_file_mut(), image::ImageFormat::Png)
        .map_err(|e| anyhow!("encode temp png: {e}"))?;
    Ok(tmp)
}

// Rebind `image` back to `::image` for the crate root use.  The
// example intentionally uses `Image` from `cognition_vision`
// AND the `image` crate under a scoped alias so both types are
// clearly named.
mod image {
    pub use ::image::*;
}

// ─── CLI ────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;

    // Load the input image via the `image` crate + convert into
    // a cognition-vision `Image` record.  The adapter re-encodes
    // it as PNG for the composed guest; this round-trip is
    // v0.1 — a future in-memory-pixel host API removes it.
    let dyn_img = ::image::ImageReader::open(&args.image)
        .with_context(|| format!("open {}", args.image.display()))?
        .decode()
        .with_context(|| format!("decode {}", args.image.display()))?
        .to_rgb8();
    let (w, h) = dyn_img.dimensions();
    let image = Image::new(w, h, PixelFormat::Rgb8, dyn_img.into_raw())
        .map_err(|e| anyhow!("cognition_vision::Image::new: {e:?}"))?;
    eprintln!(
        "loaded image: {w}x{h} rgb8, {} bytes",
        (w * h * 3) as usize
    );

    let backend =
        Arc::new(WasmosLinkedDetector::new(args.component_wasm, args.model_dir));
    let mut builder = detect().backend(backend).image(image);
    if let Some(m) = args.model {
        builder = builder.model(m);
    }
    if let Some(t) = args.score_threshold {
        builder = builder.score_threshold(t);
    }
    if let Some(n) = args.max_detections {
        builder = builder.max_detections(n);
    }

    let result = builder.run().await?;
    println!("--- detections ---");
    println!("count: {}", result.detections.len());
    for (i, d) in result.detections.iter().enumerate() {
        println!(
            "  [{i}] label={:?} score={:.3} bbox=({:.4}, {:.4}, {:.4}, {:.4})",
            d.label, d.score, d.bbox.x, d.bbox.y, d.bbox.width, d.bbox.height,
        );
    }
    Ok(())
}

struct CliArgs {
    component_wasm: PathBuf,
    model_dir: PathBuf,
    image: PathBuf,
    model: Option<String>,
    score_threshold: Option<f32>,
    max_detections: Option<u32>,
}

fn parse_args() -> Result<CliArgs> {
    let mut it = env::args().skip(1);
    let mut component_wasm: Option<PathBuf> = None;
    let mut model_dir: Option<PathBuf> = None;
    let mut image: Option<PathBuf> = None;
    let mut model: Option<String> = None;
    let mut score_threshold: Option<f32> = None;
    let mut max_detections: Option<u32> = None;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--component-wasm" => {
                component_wasm = Some(PathBuf::from(
                    it.next().ok_or_else(|| anyhow!("--component-wasm requires a path"))?,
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
            "--score-threshold" => {
                score_threshold = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--score-threshold requires a value"))?
                        .parse()
                        .context("parse --score-threshold")?,
                )
            }
            "--max-detections" => {
                max_detections = Some(
                    it.next()
                        .ok_or_else(|| anyhow!("--max-detections requires a value"))?
                        .parse()
                        .context("parse --max-detections")?,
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
        score_threshold,
        max_detections,
    })
}

fn print_help() {
    eprintln!(
        "detect_wasmos_linked — cognition::detect() driving the wasmos-linked YOLO stack

USAGE:
    detect_wasmos_linked --component-wasm <path> --model-dir <path> --image <path>
                         [--model <name>] [--score-threshold <f32>]
                         [--max-detections <u32>]

OPTIONS:
    --component-wasm      Composed detect.composed.wasm binary.
    --model-dir           YOLOv8 model + labels dir (host preopens it).
    --image               Input image (JPG / PNG / WebP).
    --model               Model name hint (default: yolov8n).
    --score-threshold     Detection score cutoff.
    --max-detections      Cap on returned boxes.
    -h, --help            Show this help.

BUILD:
    cargo build --example detect_wasmos_linked -p cognition --release"
    );
}
