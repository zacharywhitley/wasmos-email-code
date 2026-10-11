#!/usr/bin/env bash
# Compose the wasi-nn-image-classify-smoke consumer with the
# wasi-nn-ort-component satisfier for the NATIVE ORT / XNNPACK EP
# lane — the same wac plug as the sibling ort-native compose, but
# emits a differently-named artifact so the XNNPACK lane can
# aggregate as its own row alongside the default-CPU-EP lane.
#
# The wasm is byte-identical to the sibling compose today: the
# XNNPACK vs default-CPU distinction happens on the host side
# (ORT_EP=xnnpack env-var → `SessionBuilder::with_execution_providers`
# picks XnnpackExecutionProvider); shipping the two lanes under
# distinct filenames keeps the bench + provenance clean and makes
# room for a future EP-baked-into-the-artifact build (e.g. static
# XNNPACK + wasi-sdk composition — the same shape as the LiteRT
# static-XNNPACK lane).
#
# Sibling of:
#   * scripts/compose-wasi-nn-image-classify-ort-native.sh (default CPU EP)
#   * scripts/compose-wasi-nn-litert-static-xnnpack.sh (LiteRT XNNPACK)

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"
cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

echo "==> cargo component build (wasi-nn-image-classify-smoke)"
componentize_crate wasi-nn-image-classify-smoke
SMOKE="$TARGET/wasi_nn_image_classify_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

echo "==> cargo component build (wasi-nn-ort-component)"
componentize_crate wasi-nn-ort-component
SATISFIER="$TARGET/wasi_nn_ort_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

COMPOSED="$TARGET/wasi-nn-image-classify-ort-native-xnnpack-composed.wasm"
XET_ROOT="${XET_WASM_ROOT:-$HOME/git/xet-wasm}"
MODEL_COMPONENT="$XET_ROOT/target/wasm32-wasip1/release/cognition_model_component.wasm"
# plan-v1 compose (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
if [ -f "$MODEL_COMPONENT" ]; then
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-ort-native-xnnpack@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --plug model-store="$MODEL_COMPONENT" \
        --output "$COMPOSED"
else
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-ort-native-xnnpack@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --output "$COMPOSED"
fi
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

echo "==> wasm-tools validate"
wasm-tools validate "$COMPOSED" >/dev/null
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

echo
echo "done. bench this lane with:"
echo "  ORT_EP=xnnpack bash scripts/bench-native-wasi-nn-image-classify-ort-xnnpack.sh"
