#!/usr/bin/env bash
# Compose the wasi-nn-image-classify-smoke consumer with the
# wasi-nn-litert-component satisfier for the NATIVE lane — host:litert-runtime
# stays open, satisfied at runtime by the wasi-nn-native-host binary
# (which registers litert_runtime_native::add_litert_runtime_to_linker).
#
# Sibling of:
#   * scripts/compose-wasi-nn-image-classify-litert.sh (browser lane;
#     bundles the wasm-side litert-runtime-component)
#   * scripts/compose-wasi-nn-image-classify-executorch.sh
#   * scripts/compose-wasi-nn-image-classify-ort-native.sh
#   * scripts/compose-wasi-nn-image-classify-tvm-native.sh
#
# ── Compose shape ─────────────────────────────────────────────────
#
# * SMOKE:     crates/wasi-nn-image-classify-smoke          (cdylib)
# * SATISFIER: crates/wasi-nn-litert-component              (cdylib)
#   imports: host:litert-runtime/runtime@0.1.0, wasi:cli/*
#   exports: wasi:nn/*
#
# * COMPOSED (wasmos-compose):
#   imports: host:litert-runtime/runtime@0.1.0, wasi:cli/*, wasmos:image/*
#   exports: tester, wasi:cli/run@0.2.3

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

echo "==> cargo component build (wasi-nn-image-classify-smoke)"
componentize_crate wasi-nn-image-classify-smoke
SMOKE="$TARGET/wasi_nn_image_classify_smoke.wasm"
[ -f "$SMOKE" ] || { echo "error: smoke consumer wasm missing: $SMOKE" >&2; exit 1; }

echo "==> cargo component build (wasi-nn-litert-component)"
componentize_crate wasi-nn-litert-component
SATISFIER="$TARGET/wasi_nn_litert_component.wasm"
[ -f "$SATISFIER" ] || { echo "error: satisfier wasm missing: $SATISFIER" >&2; exit 1; }

COMPOSED="$TARGET/wasi-nn-image-classify-litert-native-composed.wasm"

# plan-v1 compose (task #1164 Category B). Fuses smoke + LiteRT
# satisfier + cognition-model-component in one submit-plan call
# instead of the two-step wac plug chain used previously.
XET_ROOT="${XET_WASM_ROOT:-$HOME/git/xet-wasm}"
MODEL_COMPONENT="$XET_ROOT/target/wasm32-wasip1/release/cognition_model_component.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
if [ -f "$MODEL_COMPONENT" ]; then
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-litert-native@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --plug model-store="$MODEL_COMPONENT" \
        --output "$COMPOSED"
else
    echo "==> SKIP model-store plug (cognition-model-component missing at $MODEL_COMPONENT)"
    echo "    build it: (cd $XET_ROOT && cargo component build --release --target wasm32-wasip1 -p cognition-model-component)"
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-litert-native@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --output "$COMPOSED"
fi

echo "==> wasm-tools validate"
if ! wasm-tools validate "$COMPOSED" >/dev/null 2>&1; then
    echo "error: composed artifact fails validation" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
fi

echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|host:litert-runtime|host:artifact-service|wasmos:image|tegmentum:cognition-model-store" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"
