#!/usr/bin/env bash
# scripts/bench-flow.sh — optical-flow quality validation for the
# substrate replacement plan (§6.3).
#
# Runs the composed flow guest (`flow-component-wasmos-linked`
# runner) over KITTI Flow 2015 training pairs and scores the
# predicted (dx, dy) field against the reference via EPE (end-
# point-error) in pixels — the canonical optical-flow benchmark
# metric.  EPE_i = ||predicted_i - gt_i||_2, averaged over valid
# pixels.
#
# Wall-time: each RAFT invocation is ~500-1500ms warm at KITTI
# resolution (12 iterations); 200-pair training slice takes 3-10
# min end-to-end.
#
# Prerequisites:
#   1. `flow-component-wasmos-linked` runner + composed guest wasm
#      at $COMPONENT (RAFT / GMFlow / PWC-Net bundle).
#   2. KITTI Flow 2015 training pairs at $KITTI_ROOT.
#      Expected layout:
#        $KITTI_ROOT/image_2/000000_10.png  # frame A
#        $KITTI_ROOT/image_2/000000_11.png  # frame B
#        $KITTI_ROOT/flow_occ/000000_10.png # 16-bit encoded reference flow
#      Download: https://www.cvlibs.net/datasets/kitti/eval_scene_flow.php
#
# Env knobs:
#   BIN, COMPONENT, MODEL_DIR   runner + composed wasm + model dir
#   KITTI_ROOT   parent dir with image_2/ + flow_occ/ subdirs
#                (default: /Users/…/data/kitti-flow-2015/training)
#   SLICE_N      pairs to score (default: 200 — full training set)
#   ITERATIONS   RAFT iterative refinement count (default: 12)
#   OUT_DIR      per-run outputs (default: /tmp/bench-flow)
#
# Skips cleanly when prerequisites aren't staged.

set -uo pipefail

# shellcheck source=./lib/default-bundles.sh
. "$(dirname "$0")/lib/default-bundles.sh"
DEFAULT_BUNDLE_REPO="$(default_bundle_repo flow 2>/dev/null || true)"

BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/flow-component-wasmos-linked}"
COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/flow.composed.wasm}"
MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/git/cognition-models}"
KITTI_ROOT="${KITTI_ROOT:-/Users/zacharywhitley/data/kitti-flow-2015/training}"
SLICE_N="${SLICE_N:-200}"
ITERATIONS="${ITERATIONS:-12}"
OUT_DIR="${OUT_DIR:-/tmp/bench-flow}"

echo "=== bench-flow (KITTI Flow 2015 EPE) ==="

if [ ! -x "$BIN" ]; then
    echo "SKIP: flow runner missing at $BIN"
    echo "      build with: cargo build --release -p flow-component-wasmos-linked"
    exit 0
fi
if [ ! -f "$COMPONENT" ]; then
    echo "SKIP: composed flow wasm missing at $COMPONENT"
    if [ -n "$DEFAULT_BUNDLE_REPO" ]; then
        echo "      canonical default: $DEFAULT_BUNDLE_REPO"
        echo "      compose:   cognition-hf plan $DEFAULT_BUNDLE_REPO && \\"
        echo "                 scripts/compose-substrate.sh flow"
    fi
    exit 0
fi
if [ ! -d "$KITTI_ROOT/image_2" ] || [ ! -d "$KITTI_ROOT/flow_occ" ]; then
    echo "SKIP: KITTI Flow 2015 training split missing at $KITTI_ROOT"
    echo "      download + extract: https://www.cvlibs.net/datasets/kitti/eval_scene_flow.php"
    exit 0
fi

mkdir -p "$OUT_DIR/predictions"

echo "corpus:     $KITTI_ROOT/image_2 ($SLICE_N pairs)"
echo "reference:  $KITTI_ROOT/flow_occ"
echo "iterations: $ITERATIONS"
echo "out-dir:    $OUT_DIR"
echo ""

i=0
# KITTI pairs: <stem>_10.png (frame A) + <stem>_11.png (frame B).
for a in $(find "$KITTI_ROOT/image_2" -name '*_10.png' | sort | head -n "$SLICE_N"); do
    stem=$(basename "$a" _10.png)
    b="$KITTI_ROOT/image_2/${stem}_11.png"
    if [ ! -f "$b" ]; then
        echo "  $stem: MISSING frame B (skipped)"
        continue
    fi
    out="$OUT_DIR/predictions/$stem.json"
    [ -f "$out" ] && { i=$((i+1)); continue; }
    "$BIN" \
        --component "$COMPONENT" \
        --model-dir "$MODEL_DIR" \
        --frame-a "$a" \
        --frame-b "$b" \
        --iterations "$ITERATIONS" \
        --output "$out" 2>&1 | grep -E '^inference:' || true
    i=$((i+1))
done

echo ""
echo "=== scoring ==="
python3 /Users/zacharywhitley/git/cognition/scripts/lib/flow_epe.py \
    "$OUT_DIR/predictions" \
    "$KITTI_ROOT/flow_occ"
