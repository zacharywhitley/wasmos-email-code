#!/usr/bin/env bash
# scripts/bench-segment.sh — segmentation-quality validation for
# the substrate replacement plan (§6.3).
#
# Runs the composed segment guest (`segment-component-wasmos-linked`
# runner) over a slice of MS-COCO val2017 and scores predicted
# masks against the reference annotations via COCO-style mAP at
# IoU thresholds [0.5:0.05:0.95] — the canonical instance-
# segmentation metric.
#
# Wall-time: each segment invocation is ~200-800ms warm depending
# on backbone; 500-image slice takes 5-15 min end-to-end.
#
# Prerequisites:
#   1. `segment-component-wasmos-linked` runner + composed guest
#      wasm at $COMPONENT (SAM-2 / Mask2Former / etc.).
#   2. MS-COCO val2017 images at $COCO_IMAGES ($COCO_ROOT/val2017/).
#   3. MS-COCO instances_val2017.json at $COCO_ANNOTATIONS.
#      Download: http://images.cocodataset.org/annotations/annotations_trainval2017.zip
#
# Env knobs:
#   BIN, COMPONENT, MODEL_DIR   runner + composed wasm + model dir
#   COCO_ROOT      parent dir with val2017/ + annotations/ subdirs
#                  (default: /Users/…/data/coco)
#   COCO_IMAGES    override images dir directly
#   COCO_ANNOTATIONS  override annotations JSON directly
#   ANN_FORMAT     `instances` (default; mAP via pycocotools) or
#                  `panoptic` (PQ via panopticapi — thing/stuff
#                  distinction respected).  Panoptic mode also
#                  needs $PANOPTIC_PNG_DIR + a `panoptic_val2017.json`
#                  annotations file.
#   PANOPTIC_PNG_DIR  gt PNG directory for panoptic scoring
#   SLICE_N        number of images to score (default: 500)
#   OUT_DIR        per-run outputs (default: /tmp/bench-segment)
#
# The script skips cleanly when prerequisites aren't staged so
# `scripts/bench-*.sh` can be smoke-tested on any workstation.

set -uo pipefail

# shellcheck source=./lib/default-bundles.sh
. "$(dirname "$0")/lib/default-bundles.sh"
DEFAULT_BUNDLE_REPO="$(default_bundle_repo segment 2>/dev/null || true)"

BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/segment-component-wasmos-linked}"
COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/segment.composed.wasm}"
MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/git/cognition-models}"
COCO_ROOT="${COCO_ROOT:-/Users/zacharywhitley/data/coco}"
COCO_IMAGES="${COCO_IMAGES:-$COCO_ROOT/val2017}"
ANN_FORMAT="${ANN_FORMAT:-instances}"
DEFAULT_ANN=""
case "$ANN_FORMAT" in
    instances)
        DEFAULT_ANN="$COCO_ROOT/annotations/instances_val2017.json"
        ;;
    panoptic)
        DEFAULT_ANN="$COCO_ROOT/annotations/panoptic_val2017.json"
        ;;
    *)
        echo "error: unknown ANN_FORMAT=$ANN_FORMAT (expected instances|panoptic)" >&2
        exit 2
        ;;
esac
COCO_ANNOTATIONS="${COCO_ANNOTATIONS:-$DEFAULT_ANN}"
PANOPTIC_PNG_DIR="${PANOPTIC_PNG_DIR:-$COCO_ROOT/annotations/panoptic_val2017}"
SLICE_N="${SLICE_N:-500}"
OUT_DIR="${OUT_DIR:-/tmp/bench-segment}"

echo "=== bench-segment (MS-COCO mAP@[0.5:0.95]) ==="

if [ ! -x "$BIN" ]; then
    echo "SKIP: segment runner missing at $BIN"
    echo "      build with: cargo build --release -p segment-component-wasmos-linked"
    exit 0
fi
if [ ! -f "$COMPONENT" ]; then
    echo "SKIP: composed segment wasm missing at $COMPONENT"
    if [ -n "$DEFAULT_BUNDLE_REPO" ]; then
        echo "      canonical default: $DEFAULT_BUNDLE_REPO"
        echo "      compose:   cognition-hf plan $DEFAULT_BUNDLE_REPO && \\"
        echo "                 scripts/compose-substrate.sh segment"
    else
        echo "      compose via scripts/compose-substrate.sh segment against a Mask2Former / SegFormer bundle"
    fi
    exit 0
fi
if [ ! -d "$COCO_IMAGES" ]; then
    echo "SKIP: MS-COCO val2017 images missing at $COCO_IMAGES"
    echo "      download: http://images.cocodataset.org/zips/val2017.zip"
    exit 0
fi
if [ ! -f "$COCO_ANNOTATIONS" ]; then
    echo "SKIP: MS-COCO annotations missing at $COCO_ANNOTATIONS"
    echo "      download: http://images.cocodataset.org/annotations/annotations_trainval2017.zip"
    exit 0
fi

mkdir -p "$OUT_DIR/predictions"

echo "corpus:      $COCO_IMAGES ($SLICE_N images)"
echo "annotations: $COCO_ANNOTATIONS"
echo "out-dir:     $OUT_DIR"
echo ""

# One prediction file per image.  Runner CLI shape mirrors detect's
# --image / --model-dir / --output; when the CLI lands the loop
# below runs directly.  Ordering is deterministic (sort -n) so
# repeat runs land the same slice.
i=0
for img in $(find "$COCO_IMAGES" -name '*.jpg' | sort | head -n "$SLICE_N"); do
    stem=$(basename "$img" .jpg)
    out="$OUT_DIR/predictions/$stem.json"
    [ -f "$out" ] && { i=$((i+1)); continue; }
    "$BIN" \
        --component "$COMPONENT" \
        --model-dir "$MODEL_DIR" \
        --image "$img" \
        --mask-format bitmap \
        --output "$out" 2>&1 | grep -E '^inference:' || true
    i=$((i+1))
done

echo ""
echo "=== scoring ($ANN_FORMAT) ==="
score_args=("$OUT_DIR/predictions" "$COCO_ANNOTATIONS" --annotation-format "$ANN_FORMAT")
if [ "$ANN_FORMAT" = "panoptic" ]; then
    score_args+=(--panoptic-png-dir "$PANOPTIC_PNG_DIR")
fi
python3 /Users/zacharywhitley/git/cognition/scripts/lib/segment_map.py "${score_args[@]}"
