#!/usr/bin/env bash
# Compose the wasi-nn-image-classify-smoke consumer with the
# wasi-nn-tvm-component satisfier for the NATIVE lane — host:tvm-runtime
# stays open, satisfied at runtime by the wasi-nn-native-host binary
# (which registers wasmos_host_primitives_w48::tvm::add_tvm_runtime_to_linker).
#
# Sibling of:
#   * scripts/compose-wasi-nn-image-classify-litert.sh
#   * scripts/compose-wasi-nn-image-classify-executorch.sh
#   * scripts/compose-wasi-nn-image-classify-ort-native.sh
#
# ── Compose shape ─────────────────────────────────────────────────
#
# * SMOKE:     crates/wasi-nn-image-classify-smoke          (cdylib)
#   imports:   wasi:nn/*, wasmos:image/*, wasi:cli/*
#   exports:   tegmentum:wasi-nn-image-classify-smoke/tester,
#              wasi:cli/run@0.2.3
#
# * SATISFIER: crates/wasi-nn-tvm-component                 (cdylib)
#   imports:   host:tvm-runtime/runtime@0.1.0, wasi:cli/*
#   exports:   wasi:nn/*
#
# * COMPOSED (wasmos-compose):
#   imports:   host:tvm-runtime/runtime@0.1.0, wasi:cli/*,
#              wasmos:image/*
#   exports:   tester, wasi:cli/run@0.2.3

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

# ── 2. Build the wasi-nn-tvm-component satisfier ─────────────────────
echo "==> cargo component build (wasi-nn-tvm-component)"
componentize_crate wasi-nn-tvm-component
SATISFIER="$TARGET/wasi_nn_tvm_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

# ── 3. wasmos-compose: smoke ⇔ satisfier → composed ────────────────────────
COMPOSED="$TARGET/wasi-nn-image-classify-tvm-native-composed.wasm"

# plan-v1 compose (task #1164 Category B). Fuses smoke + TVM
# satisfier + cognition-model-component in a single submit-plan.
XET_ROOT="${XET_WASM_ROOT:-$HOME/git/xet-wasm}"
MODEL_COMPONENT="$XET_ROOT/target/wasm32-wasip1/release/cognition_model_component.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
if [ -f "$MODEL_COMPONENT" ]; then
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-tvm-native@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --plug model-store="$MODEL_COMPONENT" \
        --output "$COMPOSED"
else
    echo "==> SKIP model-store plug (cognition-model-component missing at $MODEL_COMPONENT)"
    echo "    build it: (cd $XET_ROOT && cargo component build --release --target wasm32-wasip1 -p cognition-model-component)"
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-tvm-native@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --output "$COMPOSED"
fi

# ── 4. Validate ──────────────────────────────────────────────────────
echo "==> wasm-tools validate"
if ! wasm-tools validate "$COMPOSED" >/dev/null 2>&1; then
    echo "error: composed artifact fails wasm-tools validation" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
fi

# ── 5. Verify remaining imports ──────────────────────────────────────
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|host:tvm-runtime|host:artifact-service|wasmos:image|tegmentum:cognition-model-store" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi
