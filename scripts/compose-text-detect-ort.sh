#!/usr/bin/env bash
# scripts/compose-text-detect-ort.sh — plan-v1 composition
# recipe for the standalone text-detect artifact.
#
# Layered plug:
#
#   crates/text-detect-component/  — imports inference + cancel;
#                                    exports tegmentum:ai/vision
#                                    (empty-label per-region boxes)
#   crates/inference-provider-ort/ — provides
#                                    tegmentum:ai/inference
#   → dist/text-detect-ort.wasm
#
# The composed artifact imports host:onnx-runtime + cancel + wasi:*
# (satisfied by the wasmos-linked runner at
# crates/text-detect-composed-host/); exports tegmentum:ai/vision.
#
# Uses `plan_compose_pair` (spread-only) — text-detect has one
# import from inference-provider-ort and no interface collisions,
# so the flat-spread shape suffices (unlike the full OCR pipeline
# recipe at scripts/compose-ocr-pipeline-ort.sh which needs
# hand-wired binding to disambiguate two vision-exporting plugs).
#
# Override component paths with env vars for local iteration:
#   TEXT_DETECT_WASM=/abs/path bash scripts/compose-text-detect-ort.sh
#   INFERENCE_PROVIDER_WASM=/abs/path bash scripts/compose-text-detect-ort.sh

set -euo pipefail

. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

mkdir -p dist

TARGET=target/wasm32-wasip1/release

TEXT_DETECT_WASM="${TEXT_DETECT_WASM:-$TARGET/text_detect_component.wasm}"

# Prefer wasip2/release, fall back to wasip1/release, then debug —
# same probe ladder as compose-whisper-ort.sh so a fresh checkout
# builds the right artifact by default.
if [ -z "${INFERENCE_PROVIDER_WASM:-}" ]; then
    for candidate in \
        target/wasm32-wasip2/release/inference_provider_ort.wasm \
        target/wasm32-wasip1/release/inference_provider_ort.wasm \
        target/wasm32-wasip2/debug/inference_provider_ort.wasm \
        target/wasm32-wasip1/debug/inference_provider_ort.wasm
    do
        if [ -f "$candidate" ]; then
            INFERENCE_PROVIDER_WASM="$candidate"
            break
        fi
    done
fi

if [ ! -f "$TEXT_DETECT_WASM" ]; then
    echo "==> building $(basename "$TEXT_DETECT_WASM")"
    componentize_crate text-detect-component
fi

if [ -z "${INFERENCE_PROVIDER_WASM:-}" ] || [ ! -f "$INFERENCE_PROVIDER_WASM" ]; then
    echo "==> building inference_provider_ort.wasm (wasm32-wasip2 release)"
    cargo build -p inference-provider-ort --target wasm32-wasip2 --release
    INFERENCE_PROVIDER_WASM="target/wasm32-wasip2/release/inference_provider_ort.wasm"
fi

if [ ! -f "$INFERENCE_PROVIDER_WASM" ]; then
    echo "error: inference-provider-ort wasm not found at $INFERENCE_PROVIDER_WASM" >&2
    exit 1
fi

OUT="dist/text-detect-ort.wasm"

# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"

plan_compose_pair \
    --package cognition:text-detect-ort@0.1.0 \
    --smoke "$TEXT_DETECT_WASM" \
    --plug inference-provider="$INFERENCE_PROVIDER_WASM" \
    --output "$OUT"
echo "    wrote $OUT ($(du -h "$OUT" | cut -f1))"

echo
echo "==> validating composed artifact"
wasm-tools validate "$OUT" && echo "    PASS  wasm-tools validate"

echo
echo "==> composed artifact WIT surface (non-wasi imports/exports)"
wit_surface=$(wasm-tools component wit "$OUT")
echo "$wit_surface" \
    | grep -E "^  (import|export)" \
    | grep -Ev "^  (import|export) wasi:" \
    || true

echo
echo "==> exported seam (must include tegmentum:ai/vision)"
if echo "$wit_surface" | grep -q "^  export tegmentum:ai/vision"; then
    echo "    PASS  exports tegmentum:ai/vision"
else
    echo "    FAIL  tegmentum:ai/vision not exported" >&2
    exit 1
fi

echo
echo "==> inference must be satisfied"
if echo "$wit_surface" | grep -qE "^  import tegmentum:ai/inference"; then
    echo "    FAIL  tegmentum:ai/inference still unresolved after plug" >&2
    exit 1
else
    echo "    PASS  tegmentum:ai/inference fully satisfied"
fi

echo
echo "done.  run with:"
echo "  cargo run -p text-detect-composed-host -- \\"
echo "    --component $OUT \\"
echo "    --model-dir /path/to/models \\"
echo "    --image /path/to/page.png"
