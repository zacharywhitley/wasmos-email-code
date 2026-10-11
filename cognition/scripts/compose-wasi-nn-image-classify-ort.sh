#!/usr/bin/env bash
# Compose the wasi-nn-image-classify-smoke consumer with the
# ORT-backed wasi:nn provider stack.
#
# Sibling of scripts/compose-wasi-nn-image-classify-litert.sh. The
# smoke consumer is the SAME crate (deliberately runtime-agnostic —
# imports wasi:nn/* + wasmos:image/*); only the wasi:nn satisfier
# changes.
#
# The classify contract:
#
#   tester.classify(image-path, model-path) -> result<smoke-result>
#
# Reads image bytes -> wasmos:image decode -> resize 224x224 lanczos
# -> ImageNet normalize -> NCHW -> wasi:nn compute -> argmax.
#
# ── Prerequisite artifacts ────────────────────────────────────────
#
# This recipe reuses the M17.7 ORT provider stack rather than
# rebuilding the satisfier + runtime pair here. That stack is
# produced by:
#
#   bash scripts/compose-adopt.sh --provider=wasi-nn-ort-webgpu
#
# which fuses `wasi-nn-ort-webgpu.wasm` (M17.4-6 satisfier) with
# `~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
# (upstream ORT-wasm runtime, exports host:onnx-runtime). Its output
# lives at `$TARGET/inflect.composed.wasi-nn-ort-webgpu.wasm` and is
# the "step1" input this recipe consumes.
#
# Rationale for reuse: the ORT lane's runtime component is upstream
# (onnxruntime-wasm), not a workspace crate, so shipping a separate
# recipe that rebuilds the satisfier+runtime pair from scratch would
# duplicate the fragile ORT_WASM_RT gating already in
# compose-adopt.sh.
#
# ── Env vars ──────────────────────────────────────────────────────
#
# ORT_WASM_RT   (passed to compose-adopt.sh; overrides upstream
#                onnxruntime-wasm component path — see
#                scripts/compose-adopt.sh)

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

STEP1="$TARGET/inflect.composed.wasi-nn-ort-webgpu.wasm"
if [ ! -f "$STEP1" ]; then
    cat >&2 <<EOF

compose-wasi-nn-image-classify-ort: ORT provider stack missing at
$STEP1.
Produce it first:
    bash scripts/compose-adopt.sh --provider=wasi-nn-ort-webgpu

That step gates on the upstream onnxruntime-wasm runtime component
exporting host:onnx-runtime/runtime@0.1.0 — see the compose-adopt.sh
error path for the follow-up steps if the artifact is not present.

EOF
    exit 2
fi

# ── 1. Build the image-classify smoke consumer ───────────────────────
echo "==> cargo component build (wasi-nn-image-classify-smoke)"
componentize_crate wasi-nn-image-classify-smoke
SMOKE="$TARGET/wasi_nn_image_classify_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# plan-v1 compose (task #1164 Category B). cognitionc spread
# expansion (task #1171) matches wasi:* interface names ignoring
# the @version suffix — the ORT provider stack's wasi:*@0.2.6
# exports satisfy the smoke's wasi:*@0.2.3 imports.
COMPOSED="$TARGET/wasi-nn-image-classify-ort-composed.wasm"
MODEL_COMPONENT="$HOME/git/xet-wasm/target/wasm32-wasip1/release/cognition_model_component.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
if [ -f "$MODEL_COMPONENT" ]; then
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-ort@0.1.0 \
        --smoke "$SMOKE" \
        --plug ort-stack="$STEP1" \
        --plug model-store="$MODEL_COMPONENT" \
        --output "$COMPOSED"
else
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-ort@0.1.0 \
        --smoke "$SMOKE" \
        --plug ort-stack="$STEP1" \
        --output "$COMPOSED"
fi
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 4. Verify remaining imports ──────────────────────────────────────
#
# Expected open imports:
#   - wasi:* — satisfied by wasmos-browser (adopt lane) or wasmtime
#     directly (native lane, once native wasmos:image lands)
#   - wasmos:image/* — satisfied by @tegmentum/wasmos-image at adopt
#     time (JS-only in v0.1)
#   - browser:webgpu/* — satisfied by wasmos-browser's WebGPU host
#     provider (the M17.7 ORT stack imports this via the ORT-wasm
#     runtime's WebGPU compute path)
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|wasmos:image|tegmentum:cognition-model-store|browser:" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain (should only be wasi:* + wasmos:image + browser:*):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo
echo "done. bench with (once bench-runtime-wasi-nn-image-classify-ort.sh lands):"
echo "  bash scripts/bench-runtime-wasi-nn-image-classify-ort.sh"
echo
echo "or (native — currently BLOCKED, no native wasmos:image satisfier):"
echo "  wasmtime run --dir /path/to/models::/models \\"
echo "    $COMPOSED /models/cat.jpg /models/mobilenet_v2.onnx"
