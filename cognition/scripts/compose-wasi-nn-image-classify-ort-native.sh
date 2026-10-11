#!/usr/bin/env bash
# Compose the wasi-nn-image-classify-smoke consumer with the
# wasi-nn-ort-component satisfier for the NATIVE lane — host:onnx-runtime
# stays open, satisfied at runtime by an ORT-backed wasmtime host
# (see docs/host-onnx-runtime-plan or the sibling
# wasi-nn-native-host discipline for the wiring shape).
#
# Sibling of:
#   * scripts/compose-wasi-nn-image-classify-litert.sh (LiteRT lane)
#   * scripts/compose-wasi-nn-image-classify-executorch.sh (ExecuTorch)
#   * scripts/compose-wasi-nn-image-classify-ort.sh (browser-webgpu ORT)
#
# ── Compose shape ─────────────────────────────────────────────────
#
# * SMOKE:     crates/wasi-nn-image-classify-smoke          (cdylib)
#   imports:   wasi:nn/*, wasmos:image/*, wasi:cli/*
#   exports:   tegmentum:wasi-nn-image-classify-smoke/tester,
#              wasi:cli/run@0.2.3
#
# * SATISFIER: crates/wasi-nn-ort-component                 (cdylib)
#   imports:   host:onnx-runtime/runtime@0.1.0,
#              host:artifact-service/*, wasi:cli/*
#   exports:   wasi:nn/*
#
# * COMPOSED (wasmos-compose):
#   imports:   host:onnx-runtime/runtime@0.1.0,
#              host:artifact-service/*, wasi:cli/*, wasmos:image/*
#   exports:   tester, wasi:cli/run@0.2.3
#
# ── Native satisfier chain ────────────────────────────────────────
#
# The composed artifact is intended for a wasmtime host binary
# (v0.1 planned: `crates/ort-native-host` OR an extension of
# `crates/wasi-nn-native-host` that additionally registers
# `wasmos_host_primitives_w48::onnx::add_onnx_runtime_to_linker`).
# That host binary satisfies host:onnx-runtime natively via `ort`
# (2.0.0-rc.10) so the composed artifact runs without a Node/browser
# ORT-wasm runtime component in the loop.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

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

# ── 2. Build the wasi-nn-ort-component satisfier ─────────────────────
echo "==> cargo component build (wasi-nn-ort-component)"
componentize_crate wasi-nn-ort-component
SATISFIER="$TARGET/wasi_nn_ort_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

# plan-v1 compose (task #1164 Category B). Fuses smoke + ORT
# satisfier + cognition-model-component in one submit-plan.
COMPOSED="$TARGET/wasi-nn-image-classify-ort-native-composed.wasm"
XET_ROOT="${XET_WASM_ROOT:-$HOME/git/xet-wasm}"
MODEL_COMPONENT="$XET_ROOT/target/wasm32-wasip1/release/cognition_model_component.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
if [ -f "$MODEL_COMPONENT" ]; then
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-ort-native@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --plug model-store="$MODEL_COMPONENT" \
        --output "$COMPOSED"
else
    echo "==> SKIP model-store plug (cognition-model-component missing at $MODEL_COMPONENT)"
    echo "    build it: (cd $XET_ROOT && cargo component build --release --target wasm32-wasip1 -p cognition-model-component)"
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-ort-native@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --output "$COMPOSED"
fi

# ── 4. Validate the composed artifact ────────────────────────────────
echo "==> wasm-tools validate"
if ! wasm-tools validate "$COMPOSED" >/dev/null 2>&1; then
    echo "error: composed artifact fails wasm-tools validation" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
fi

# ── 5. Verify remaining imports ──────────────────────────────────────
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|host:onnx-runtime|host:artifact-service|wasmos:image|tegmentum:cognition-model-store" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain (should only be wasi:* + host:onnx-runtime + host:artifact-service + wasmos:image):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo
echo "done. bench with (once bench-native-wasi-nn-image-classify-ort.sh lands):"
echo "  bash scripts/bench-native-wasi-nn-image-classify-ort.sh"
