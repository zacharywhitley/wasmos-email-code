#!/usr/bin/env bash
# Compose the wasi-nn-image-classify-smoke consumer with the
# wasi-nn-litert-component satisfier + the wasm-side static-linked
# litert-runtime-component (XNNPACK arm).
#
# Sibling of scripts/compose-wasi-nn-litert-static-xnnpack.sh. The
# structural difference: the smoke consumer here imports
# `wasmos:image/*` in addition to wasi:nn — that import stays OPEN
# after wac-plug and is satisfied at runtime by the JS-side
# `@tegmentum/wasmos-image` package (sharp/libvips backend on Node;
# libvips.js on browser once that backend lands).
#
# The classify contract:
#
#   tester.classify(image-path, model-path) -> result<smoke-result>
#
# Reads image bytes → wasmos:image decode → resize 224×224 lanczos
# → ImageNet normalize → NCHW → wasi:nn compute → argmax.
#
# ── Runtime lane dispatch ─────────────────────────────────────────
#
# v0.1 hard-codes the LiteRT lane. Sibling compose scripts for the
# ORT and ExecuTorch lanes (compose-wasi-nn-image-classify-ort.sh,
# compose-wasi-nn-image-classify-executorch.sh) land in follow-on
# commits — same shape as this script but with the ORT / ExecuTorch
# satisfier + runtime component substituted at steps 2-3.
#
# ── Env vars ──────────────────────────────────────────────────────
#
# LITERT_WASI_BUILD_DIR   passed through to litert-runtime-component's
#                         build.rs. Default: $HOME/git/LiteRT/cmake_build_wasi_sdk.
#                         Must be built WITH --with-xnnpack — see
#                         compose-wasi-nn-litert-static-xnnpack.sh header
#                         for the pattern.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

LITERT_WASI_BUILD_DIR="${LITERT_WASI_BUILD_DIR:-$HOME/git/LiteRT/cmake_build_wasi_sdk}"

if [ ! -f "$LITERT_WASI_BUILD_DIR/libtensorflowlite_c.a" ]; then
    cat >&2 <<EOF

compose-wasi-nn-image-classify-litert: wasi-sdk build artifacts missing at
$LITERT_WASI_BUILD_DIR/libtensorflowlite_c.a.
Produce them first:
    bash scripts/build-litert-wasi-sdk.sh --clean --with-xnnpack

EOF
    exit 2
fi

if [ ! -f "$LITERT_WASI_BUILD_DIR/_deps/xnnpack-build/libXNNPACK.a" ]; then
    cat >&2 <<EOF

compose-wasi-nn-image-classify-litert: libXNNPACK.a not found at
$LITERT_WASI_BUILD_DIR/_deps/xnnpack-build/libXNNPACK.a — rebuild:
    bash scripts/build-litert-wasi-sdk.sh --clean --with-xnnpack

EOF
    exit 2
fi

TARGET=target/wasm32-wasip1/release

# ── 1. Build the image-classify smoke consumer ───────────────────────
echo "==> cargo component build (wasi-nn-image-classify-smoke)"
componentize_crate wasi-nn-image-classify-smoke
SMOKE="$TARGET/wasi_nn_image_classify_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# ── 2. Build the wasi-nn-litert-component satisfier ──────────────────
echo "==> cargo component build (wasi-nn-litert-component)"
componentize_crate wasi-nn-litert-component
SATISFIER="$TARGET/wasi_nn_litert_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

# ── 3. Build the wasm-side litert-runtime-component (XNNPACK arm) ────
echo "==> cargo component build (litert-runtime-component, XNNPACK arm)"
LITERT_WASI_BUILD_DIR="$LITERT_WASI_BUILD_DIR" \
    componentize_crate litert-runtime-component

RUNTIME="$TARGET/litert_runtime_component.wasm"
if [ ! -f "$RUNTIME" ]; then
    echo "error: litert-runtime-component wasm missing: $RUNTIME" >&2
    exit 1
fi
echo "    runtime: $RUNTIME ($(du -h "$RUNTIME" | cut -f1))"

# plan-v1 compose (task #1164 Category B). The wire is two-tier:
# (a) runtime plugs into satisfier (fuses host:litert-runtime),
# then (b) smoke + step1 + cognition-model-component.
# `plan_compose_pair`'s flat-siblings shape only wires each plug
# into the smoke, not sideways between plugs — so we call it
# TWICE, mirroring the original two-step wac plug chain.
COMPOSED="$TARGET/wasi-nn-image-classify-litert-composed.wasm"
STEP1="$TARGET/wasi-nn-image-classify-litert-step1.wasm"
MODEL_COMPONENT="$HOME/git/xet-wasm/target/wasm32-wasip1/release/cognition_model_component.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"

# Step 1 — satisfier + runtime (fuses host:litert-runtime).
plan_compose_pair \
    --package cognition:wasi-nn-image-classify-litert-step1@0.1.0 \
    --smoke "$SATISFIER" \
    --plug runtime="$RUNTIME" \
    --output "$STEP1"

if wasm-tools component wit "$STEP1" | grep -qE '^\s*import host:litert-runtime'; then
    echo "error: step1 still imports host:litert-runtime — plan-v1 did not fuse" >&2
    wasm-tools component wit "$STEP1" | grep '^  import'
    exit 1
fi

# Step 2 — smoke + step1 + cognition-model-component.
if [ -f "$MODEL_COMPONENT" ]; then
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-litert@0.1.0 \
        --smoke "$SMOKE" \
        --plug provider="$STEP1" \
        --plug model-store="$MODEL_COMPONENT" \
        --output "$COMPOSED"
else
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-litert@0.1.0 \
        --smoke "$SMOKE" \
        --plug provider="$STEP1" \
        --output "$COMPOSED"
fi
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 5. Validate the composed artifact ────────────────────────────────
echo "==> wasm-tools validate"
if ! wasm-tools validate "$COMPOSED" >/dev/null 2>&1; then
    echo "error: composed artifact fails wasm-tools validation" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
fi

# ── 6. Verify remaining imports ──────────────────────────────────────
#
# Expected open imports:
#   - wasi:* — satisfied by wasmos-browser (adopt lane) or wasmtime
#     directly (native lane)
#   - wasmos:image/* — satisfied by @tegmentum/wasmos-image at adopt
#     time. NO native satisfier ships in v0.1 — a native wasmtime
#     run would fail at wasmos:image import resolution. Adopt lane
#     via node + wasmos-browser is the only supported runtime path
#     for now.
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|wasmos:image|tegmentum:cognition-model-store" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain (should only be wasi:* + wasmos:image):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo
echo "done. bench with:"
echo "  bash scripts/bench-runtime-wasi-nn-image-classify-litert.sh"
echo
echo "or (native — currently BLOCKED, no native wasmos:image satisfier):"
echo "  wasmtime run --dir /path/to/models::/models \\"
echo "    $COMPOSED /models/cat.jpg /models/mobilenet_v2.tflite"
echo "  # would fail at wasmos:image/image@0.1.0 import — the JS-only"
echo "  # v0.1 satisfier lives in wasmos/packages/wasmos-image/;"
echo "  # a Rust-side libvips or pure-Rust image crate lands as a"
echo "  # follow-on to enable this."
