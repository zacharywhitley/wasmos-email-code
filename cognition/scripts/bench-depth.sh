#!/usr/bin/env bash
# scripts/bench-depth.sh — monocular-depth quality validation for
# the substrate replacement plan (§6.3).
#
# Runs the composed depth guest (`depth-component-wasmos-linked`
# runner) over the NYU Depth V2 official test split and scores
# predicted depth against the reference via RMSE (root-mean-square
# error) in meters — the canonical monocular-depth benchmark
# metric.
#
# Wall-time: each depth invocation is ~100-500ms warm depending on
# backbone.  NYUv2 official test split is 654 images; full run
# ~2-10 min.
#
# Prerequisites:
#   1. `depth-component-wasmos-linked` runner + composed guest
#      wasm at $COMPONENT (Depth-Anything / DPT / MiDaS bundle).
#   2. NYU Depth V2 test split at $NYUV2_ROOT — RGB images at
#      $NYUV2_ROOT/rgb/*.png + reference depth at
#      $NYUV2_ROOT/depth/*.npy (or .png with mm-encoded depth).
#      Download: https://cs.nyu.edu/~fergus/datasets/nyu_depth_v2.html
#
# Env knobs:
#   BIN, COMPONENT, MODEL_DIR   runner + composed wasm + model dir
#   NYUV2_ROOT   parent dir with rgb/ + depth/ subdirs
#                (default: /Users/…/data/nyuv2/test)
#   SLICE_N      images to score (default: 654 — full test split)
#   DEPTH_SCALE  meters | normalized | raw (default: normalized;
#                see wit/estimate.wit's depth-scale enum)
#   OUT_DIR      per-run outputs (default: /tmp/bench-depth)
#
# Skips cleanly when prerequisites aren't staged.

set -uo pipefail

# shellcheck source=./lib/default-bundles.sh
. "$(dirname "$0")/lib/default-bundles.sh"
DEFAULT_BUNDLE_REPO="$(default_bundle_repo depth 2>/dev/null || true)"

BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/depth-component-wasmos-linked}"
COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/depth.composed.wasm}"
MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/git/cognition-models}"
NYUV2_ROOT="${NYUV2_ROOT:-/Users/zacharywhitley/data/nyuv2/test}"
SLICE_N="${SLICE_N:-654}"
DEPTH_SCALE="${DEPTH_SCALE:-normalized}"
OUT_DIR="${OUT_DIR:-/tmp/bench-depth}"

echo "=== bench-depth (NYUv2 RMSE) ==="

if [ ! -x "$BIN" ]; then
    echo "SKIP: depth runner missing at $BIN"
    echo "      build with: cargo build --release -p depth-component-wasmos-linked"
    exit 0
fi
if [ ! -f "$COMPONENT" ]; then
    echo "SKIP: composed depth wasm missing at $COMPONENT"
    if [ -n "$DEFAULT_BUNDLE_REPO" ]; then
        echo "      canonical default: $DEFAULT_BUNDLE_REPO"
        echo "      compose:   cognition-hf plan $DEFAULT_BUNDLE_REPO && \\"
        echo "                 scripts/compose-substrate.sh depth"
    fi
    exit 0
fi
if [ ! -d "$NYUV2_ROOT/rgb" ] || [ ! -d "$NYUV2_ROOT/depth" ]; then
    echo "SKIP: NYUv2 test split missing at $NYUV2_ROOT (need rgb/ + depth/ subdirs)"
    echo "      download + extract: https://cs.nyu.edu/~fergus/datasets/nyu_depth_v2.html"
    exit 0
fi

mkdir -p "$OUT_DIR/predictions"

echo "corpus:     $NYUV2_ROOT/rgb ($SLICE_N images)"
echo "reference:  $NYUV2_ROOT/depth"
echo "scale:      $DEPTH_SCALE"
echo "out-dir:    $OUT_DIR"
echo ""

i=0
for img in $(find "$NYUV2_ROOT/rgb" -maxdepth 1 -type f \( -name '*.png' -o -name '*.jpg' \) | sort | head -n "$SLICE_N"); do
    stem=$(basename "$img")
    stem="${stem%.*}"
    out="$OUT_DIR/predictions/$stem.json"
    [ -f "$out" ] && { i=$((i+1)); continue; }
    "$BIN" \
        --component "$COMPONENT" \
        --model-dir "$MODEL_DIR" \
        --image "$img" \
        --scale "$DEPTH_SCALE" \
        --output "$out" 2>&1 | grep -E '^inference:' || true
    i=$((i+1))
done

echo ""
echo "=== scoring ==="
python3 /Users/zacharywhitley/git/cognition/scripts/lib/depth_rmse.py \
    "$OUT_DIR/predictions" \
    "$NYUV2_ROOT/depth" \
    "$DEPTH_SCALE"
