//! End-to-end MOT16 driver: composed detect wasm per frame + ByteTrack
//! association.  Exercises the full detect + track pipeline instead
//! of the interim `cognition-tracking-runtime/examples/mot16_run`
//! shape that consumes MOT16's provided `det.txt` directly.
//!
//! Per frame:
//!   1. run `run_detect(image_path)` via the composed detect wasm
//!      the caller staged (mirrors what `detect-component-wasmos-linked`'s
//!      CLI does)
//!   2. denormalise the detection boxes into pixel space
//!   3. feed them as `Observation`s to `ByteTrack::step`
//!   4. emit MOT16-standard tracked-object CSV lines
//!
//! Usage:
//!
//!     cargo run --release --example mot16_e2e -p detect-component-wasmos-linked -- \
//!         --component /path/to/detect.composed.wasm \
//!         --model-dir /path/to/model-bundle \
//!         --frames-dir /path/to/MOT16-02/img1 \
//!         --output /tmp/MOT16-02.pred.txt
//!
//! The result is consumed by `scripts/lib/track_mota.py` the same
//! way `mot16_run`'s output is; the two shapes are wire-compatible.

use std::fs;
use std::path::{Path, PathBuf};
use std::io::{BufWriter, Write};

use anyhow::{Context, Result};
use clap::Parser;
use cognition_tracking_runtime::{BBox, ByteTrack, ByteTrackConfig, Observation};
use detect_component_wasmos_linked::{run_detect, DetectRequest};

#[derive(Parser, Debug)]
#[command(
    name = "mot16_e2e",
    about = "Composed detect wasm + ByteTrack over an MOT16 sequence"
)]
struct Args {
    /// Composed detect wasm.  See scripts/compose.sh's detect
    /// mode (or scripts/compose-substrate.sh's track-bytetrack
    /// mode).
    #[arg(long)]
    component: PathBuf,

    /// Model bundle directory (preopened at `/models/yolov8n`
    /// inside the guest).  Must contain the ONNX weights + any
    /// label / config sidecars the composed detect guest expects.
    #[arg(long)]
    model_dir: PathBuf,

    /// Directory of frame images.  MOT16 convention is
    /// `<seq>/img1/000001.jpg`, `000002.jpg`, …; frames are
    /// enumerated by sorted file name.
    #[arg(long)]
    frames_dir: PathBuf,

    /// Output MOT16 CSV path.
    #[arg(long)]
    output: PathBuf,

    /// ByteTrack thresholds — mirror the mot16_run defaults.
    #[arg(long, default_value_t = 0.5)]
    high_thresh: f32,
    #[arg(long, default_value_t = 0.1)]
    low_thresh: f32,
    #[arg(long, default_value_t = 0.3)]
    match_iou: f32,
    #[arg(long, default_value_t = 3)]
    min_hits: u32,
    #[arg(long, default_value_t = 30)]
    max_age: u32,

    /// Per-frame detector knob — passed through to `run_detect`
    /// as `DetectRequest.confidence`.
    #[arg(long)]
    detect_confidence: Option<f32>,

    /// Optional cap on frames processed (0 = all).  Useful for
    /// smoke-testing against a large sequence.
    #[arg(long, default_value_t = 0)]
    limit: u32,
}

fn frame_paths(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)
        .with_context(|| format!("read_dir {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        match path.extension().and_then(|e| e.to_str()) {
            Some("jpg") | Some("jpeg") | Some("png") | Some("webp") => out.push(path),
            _ => {}
        }
    }
    out.sort();
    Ok(out)
}

fn main() -> Result<()> {
    let args = Args::parse();
    let frames = frame_paths(&args.frames_dir)?;
    if frames.is_empty() {
        anyhow::bail!(
            "no frames found under {}",
            args.frames_dir.display()
        );
    }
    let n_frames = if args.limit == 0 {
        frames.len()
    } else {
        (args.limit as usize).min(frames.len())
    };
    eprintln!(
        "mot16_e2e: {} frames from {} (limit {})",
        n_frames,
        args.frames_dir.display(),
        args.limit
    );

    let mut tracker = ByteTrack::new(ByteTrackConfig {
        high_thresh: args.high_thresh,
        low_thresh: args.low_thresh,
        match_iou_thresh: args.match_iou,
        min_hits: args.min_hits,
        max_age: args.max_age,
    });

    if let Some(parent) = args.output.parent() {
        fs::create_dir_all(parent).ok();
    }
    let out_file = fs::File::create(&args.output)
        .with_context(|| format!("create {}", args.output.display()))?;
    let mut out = BufWriter::new(out_file);

    let mut n_track_rows = 0usize;
    let mut total_detect_seconds = 0f64;

    for (frame_idx, path) in frames.iter().take(n_frames).enumerate() {
        let frame_number = (frame_idx + 1) as u32; // MOT16 frames are 1-indexed
        let request = DetectRequest {
            component_wasm: args.component.clone(),
            model_dir: args.model_dir.clone(),
            image_path: path.clone(),
            confidence: args.detect_confidence,
            iou: None,
            max_detections: None,
        };
        let detect_result = run_detect(&request)
            .with_context(|| format!("run_detect on frame {}", frame_number))?;
        total_detect_seconds += detect_result.inference_seconds;

        // vision.detect returns pixel-space boxes on this crate
        // (the DetectResult carries `pixel_*` fields that already
        // multiplied normalised coords by source dims).
        let observations: Vec<Observation> = detect_result
            .detections
            .iter()
            .map(|d| Observation {
                bbox: BBox::xywh(
                    d.pixel_x,
                    d.pixel_y,
                    d.pixel_width,
                    d.pixel_height,
                ),
                score: d.confidence,
                label: d.label.clone(),
            })
            .collect();

        let outputs = tracker.step(&observations);
        for o in &outputs {
            writeln!(
                out,
                "{},{},{:.1},{:.1},{:.1},{:.1},{:.3},-1,-1,-1",
                frame_number,
                o.id,
                o.bbox.x,
                o.bbox.y,
                o.bbox.width,
                o.bbox.height,
                o.score,
            )
            .with_context(|| format!("write {}", args.output.display()))?;
            n_track_rows += 1;
        }
        if frame_number % 25 == 0 {
            eprintln!(
                "  frame {frame_number}: {} detections → {} tracks (total rows {n_track_rows})",
                detect_result.detections.len(),
                outputs.len(),
            );
        }
    }

    eprintln!(
        "wrote {n_track_rows} track rows across {n_frames} frames → {}",
        args.output.display()
    );
    eprintln!(
        "total detect inference: {:.2}s  (avg {:.3}s / frame)",
        total_detect_seconds,
        total_detect_seconds / n_frames as f64,
    );
    Ok(())
}
