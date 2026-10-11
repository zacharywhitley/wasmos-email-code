//! MOT16-shaped ByteTrack driver — the interim reproduction path
//! `scripts/bench-track.sh` uses ahead of the composed track
//! guest / runner CLI landing.
//!
//! Reads a MOT16 sequence's `det/det.txt` (one line per detection
//! in the sequence's provided detector output, MOT16 convention):
//!
//!     frame, id=-1, bb_left, bb_top, bb_w, bb_h, conf, -1, -1, -1
//!
//! Feeds each frame's detections to `ByteTrack::step`.  Emits the
//! tracked-objects MOT16-standard CSV to `--output`:
//!
//!     frame, track_id, bb_left, bb_top, bb_w, bb_h, conf, -1, -1, -1
//!
//! Consumed by `scripts/lib/track_mota.py` for MOTA scoring.
//!
//! Usage:
//!
//!     cargo run --example mot16_run -p cognition-tracking-runtime -- \
//!         --detections /path/to/MOT16-02/det/det.txt \
//!         --output /tmp/MOT16-02.pred.txt \
//!         [--min-detection-score 0.1]
//!         [--high-thresh 0.5] [--low-thresh 0.1]
//!         [--match-iou 0.3] [--min-hits 3] [--max-age 30]

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

use clap::Parser;
use cognition_tracking_runtime::{BBox, ByteTrack, ByteTrackConfig, Observation};

#[derive(Parser, Debug)]
#[command(
    name = "mot16_run",
    about = "Run ByteTrack over an MOT16-format det.txt and emit MOT16-format tracks"
)]
struct Args {
    /// Path to the sequence's `det/det.txt` (or an equivalent
    /// pre-computed detection output).
    #[arg(long)]
    detections: PathBuf,

    /// Output path for the MOT16-format tracked-object CSV.
    #[arg(long)]
    output: PathBuf,

    /// Drop detections with score below this before feeding into
    /// ByteTrack.  MOT16 det.txt often carries DPM confidences
    /// spanning a wide range; a floor keeps very-low-confidence
    /// noise from swamping the tracker.
    #[arg(long, default_value_t = 0.0)]
    min_detection_score: f32,

    /// ByteTrack high-threshold — pass 1 associates detections
    /// above this against confirmed tracks.
    #[arg(long, default_value_t = 0.5)]
    high_thresh: f32,

    /// ByteTrack low-threshold — pass 2 rescue-matches
    /// detections in `[low_thresh, high_thresh)` against
    /// unmatched tracks (the "byte" part of ByteTrack).
    #[arg(long, default_value_t = 0.1)]
    low_thresh: f32,

    /// IoU threshold — assignment pairs below this are rejected.
    #[arg(long, default_value_t = 0.3)]
    match_iou: f32,

    /// Minimum consecutive hits before a track promotes from
    /// Tentative to Confirmed.
    #[arg(long, default_value_t = 3)]
    min_hits: u32,

    /// Number of frames a track can miss before being purged.
    #[arg(long, default_value_t = 30)]
    max_age: u32,
}

/// One row from det.txt.
struct Detection {
    frame: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    score: f32,
}

fn parse_detections(path: &PathBuf) -> Result<Vec<Detection>, String> {
    let file =
        File::open(path).map_err(|e| format!("opening {}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (lineno, line) in BufReader::new(file).lines().enumerate() {
        let line = line
            .map_err(|e| format!("reading {} line {}: {e}", path.display(), lineno + 1))?;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() < 7 {
            continue;
        }
        let frame: u32 = parts[0].parse().unwrap_or(0);
        let x: f32 = parts[2].parse().unwrap_or(0.0);
        let y: f32 = parts[3].parse().unwrap_or(0.0);
        let w: f32 = parts[4].parse().unwrap_or(0.0);
        let h: f32 = parts[5].parse().unwrap_or(0.0);
        let score: f32 = parts[6].parse().unwrap_or(1.0);
        out.push(Detection {
            frame,
            x,
            y,
            w,
            h,
            score,
        });
    }
    Ok(out)
}

fn normalise_score(score: f32) -> f32 {
    // MOT16 det.txt scores are often DPM-style raw confidences
    // spanning ~-1..2 range.  ByteTrack expects `[0.0, 1.0]`.
    // Sigmoid-squashing is the common convention.
    1.0 / (1.0 + (-score).exp())
}

fn main() -> Result<(), String> {
    let args = Args::parse();
    let mut detections = parse_detections(&args.detections)?;
    detections.sort_by_key(|d| d.frame);

    let mut by_frame: BTreeMap<u32, Vec<Observation>> = BTreeMap::new();
    for d in detections {
        let score = normalise_score(d.score);
        if score < args.min_detection_score {
            continue;
        }
        by_frame.entry(d.frame).or_default().push(Observation {
            bbox: BBox::xywh(d.x, d.y, d.w, d.h),
            score,
            label: "person".into(),
        });
    }

    let cfg = ByteTrackConfig {
        high_thresh: args.high_thresh,
        low_thresh: args.low_thresh,
        match_iou_thresh: args.match_iou,
        min_hits: args.min_hits,
        max_age: args.max_age,
    };
    let mut tracker = ByteTrack::new(cfg);

    if let Some(parent) = args.output.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let out_file = File::create(&args.output)
        .map_err(|e| format!("creating {}: {e}", args.output.display()))?;
    let mut out = BufWriter::new(out_file);

    let last_frame = by_frame.keys().last().copied().unwrap_or(0);
    let mut n_tracks = 0usize;
    for frame in 1..=last_frame {
        let obs = by_frame.remove(&frame).unwrap_or_default();
        let outputs = tracker.step(&obs);
        for o in &outputs {
            writeln!(
                out,
                "{},{},{:.1},{:.1},{:.1},{:.1},{:.3},-1,-1,-1",
                frame,
                o.id,
                o.bbox.x,
                o.bbox.y,
                o.bbox.width,
                o.bbox.height,
                o.score,
            )
            .map_err(|e| format!("writing {}: {e}", args.output.display()))?;
            n_tracks += 1;
        }
    }
    eprintln!(
        "wrote {} track rows across {} frames → {}",
        n_tracks,
        last_frame,
        args.output.display()
    );
    Ok(())
}
