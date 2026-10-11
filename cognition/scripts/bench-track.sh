#!/usr/bin/env bash
# scripts/bench-track.sh — multi-object-tracking quality validation
# for the substrate replacement plan (§6.3).
#
# Runs the ByteTrack tracker over an MOT16 sequence's pre-computed
# `det/det.txt` and scores the predicted tracks against the ground
# truth via MOTA (Multi-Object Tracking Accuracy) — the canonical
# MOT benchmark metric.  MOTA = 1 - (FN + FP + IDSW) / GT.
#
# Uses the `mot16_run` example on `cognition-tracking-runtime`
# (the pure-Rust ByteTrack primitives) by default — this
# isolates tracker quality by consuming the MOT16-provided
# `det.txt` directly, matching the MOT-challenge evaluation
# protocol.  The `MODE=e2e` variant instead runs
# `mot16_e2e` (`detect-component-wasmos-linked`'s example) which
# invokes the composed detect wasm per frame and feeds
# detections to ByteTrack — full pipeline validation, requires
# a staged detect bundle.
#
# Wall-time: each frame is a Kalman + Hungarian pass with the
# supplied detections; MOT16-02 (600 frames, ~28 gt/frame) runs
# in under a second; MOT16-04 (1050 frames) ~1-2s.
#
# Prerequisites:
#   1. `cargo build --release --example mot16_run -p cognition-tracking-runtime`
#      lands the driver at $BIN.
#   2. MOT16 sequences at $MOT16_ROOT — each sequence dir must
#      carry `det/det.txt` (detector output) + `gt/gt.txt`
#      (ground truth).  Download: https://motchallenge.net/data/MOT16/
#
# Env knobs:
#   MODE           `det-txt` (default) — feed MOT16 det.txt into
#                  the pure-Rust ByteTrack (`mot16_run`); OR
#                  `e2e` — run the composed detect wasm per frame
#                  and track its output (`mot16_e2e`, needs a
#                  staged detect bundle).
#   BIN            path to the driver (defaults per MODE)
#   COMPONENT      composed detect wasm  (MODE=e2e only)
#   MODEL_DIR      detect model bundle   (MODE=e2e only)
#   MOT16_ROOT     parent dir with MOT16-*/  subdirs
#                  (default: /Users/…/data/MOT16/train)
#   SEQUENCES      space-separated list of seq names
#                  (default: "MOT16-02 MOT16-04 MOT16-09")
#   MIN_DET_SCORE  drop MOT16 det.txt rows below this (sigmoid-
#                  normalised) score.  Default: 0.1.  (MODE=det-txt
#                  only)
#   OUT_DIR        per-run outputs (default: /tmp/bench-track)
#
# Skips cleanly when prerequisites aren't staged.

set -uo pipefail

# shellcheck source=./lib/default-bundles.sh
. "$(dirname "$0")/lib/default-bundles.sh"
DEFAULT_BUNDLE_REPO="$(default_bundle_repo track-bytetrack 2>/dev/null || true)"

MODE="${MODE:-det-txt}"
case "$MODE" in
    det-txt)
        BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/examples/mot16_run}"
        ;;
    e2e)
        BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/examples/mot16_e2e}"
        COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/detect.composed.wasm}"
        MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/git/cognition-models}"
        ;;
    *)
        echo "error: unknown MODE=$MODE (expected det-txt | e2e)" >&2
        exit 2
        ;;
esac
MOT16_ROOT="${MOT16_ROOT:-/Users/zacharywhitley/data/MOT16/train}"
SEQUENCES="${SEQUENCES:-MOT16-02 MOT16-04 MOT16-09}"
MIN_DET_SCORE="${MIN_DET_SCORE:-0.1}"
OUT_DIR="${OUT_DIR:-/tmp/bench-track}"

echo "=== bench-track (MOT16 MOTA) ==="

if [ ! -x "$BIN" ]; then
    case "$MODE" in
        det-txt)
            echo "SKIP: mot16_run driver missing at $BIN"
            echo "      build: cargo build --release --example mot16_run -p cognition-tracking-runtime"
            ;;
        e2e)
            echo "SKIP: mot16_e2e driver missing at $BIN"
            echo "      build: cargo build --release --example mot16_e2e -p detect-component-wasmos-linked"
            ;;
    esac
    if [ -n "$DEFAULT_BUNDLE_REPO" ]; then
        echo "      note:  end-to-end (detector + tracker) composed track guest pairs with"
        echo "             $DEFAULT_BUNDLE_REPO — see benches/default-bundles.toml"
    fi
    exit 0
fi
if [ "$MODE" = "e2e" ]; then
    if [ ! -f "${COMPONENT:-}" ]; then
        echo "SKIP: composed detect wasm missing at ${COMPONENT:-<unset>}"
        echo "      compose:   cognition-hf plan $DEFAULT_BUNDLE_REPO && \\"
        echo "                 scripts/compose-substrate.sh track-bytetrack"
        exit 0
    fi
    if [ ! -d "${MODEL_DIR:-}" ]; then
        echo "SKIP: detect model bundle missing at ${MODEL_DIR:-<unset>}"
        exit 0
    fi
fi
if [ ! -d "$MOT16_ROOT" ]; then
    echo "SKIP: MOT16 sequences missing at $MOT16_ROOT"
    echo "      download: https://motchallenge.net/data/MOT16/"
    exit 0
fi

mkdir -p "$OUT_DIR"

echo "sequences: $SEQUENCES"
echo "out-dir:   $OUT_DIR"
echo ""

for seq in $SEQUENCES; do
    seq_dir="$MOT16_ROOT/$seq"
    gt_file="$seq_dir/gt/gt.txt"
    if [ ! -f "$gt_file" ]; then
        echo "  $seq: MISSING gt/gt.txt (skipped)"
        continue
    fi
    pred_file="$OUT_DIR/$seq.pred.txt"
    if [ -f "$pred_file" ]; then
        echo "  $seq: predictions already cached ($pred_file)"
        continue
    fi

    echo "── $seq ──"
    case "$MODE" in
        det-txt)
            det_file="$seq_dir/det/det.txt"
            if [ ! -f "$det_file" ]; then
                echo "  $seq: MISSING det/det.txt (skipped)"
                continue
            fi
            "$BIN" \
                --detections "$det_file" \
                --output "$pred_file" \
                --min-detection-score "$MIN_DET_SCORE"
            ;;
        e2e)
            frames_dir="$seq_dir/img1"
            if [ ! -d "$frames_dir" ]; then
                echo "  $seq: MISSING img1/ (skipped)"
                continue
            fi
            "$BIN" \
                --component "$COMPONENT" \
                --model-dir "$MODEL_DIR" \
                --frames-dir "$frames_dir" \
                --output "$pred_file"
            ;;
    esac
done

echo ""
echo "=== scoring ==="
python3 /Users/zacharywhitley/git/cognition/scripts/lib/track_mota.py \
    "$OUT_DIR" \
    "$MOT16_ROOT" \
    "$SEQUENCES"
