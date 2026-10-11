#!/usr/bin/env bash
# Compose the wasi-nn-embed-smoke consumer with the wasi-nn-ort-component
# satisfier for the NATIVE lane — host:onnx-runtime stays open,
# satisfied at runtime by the wasi-nn-native-host binary.
#
# Sibling of scripts/compose-wasi-nn-image-classify-ort-native.sh —
# same shape, different workload (text embeddings vs image classify).

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"
cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

echo "==> cargo component build (wasi-nn-embed-smoke)"
componentize_crate wasi-nn-embed-smoke
SMOKE="$TARGET/wasi_nn_embed_smoke.wasm"
[ -f "$SMOKE" ] || { echo "smoke wasm missing: $SMOKE" >&2; exit 1; }

echo "==> cargo component build (wasi-nn-ort-component)"
componentize_crate wasi-nn-ort-component
SATISFIER="$TARGET/wasi_nn_ort_component.wasm"
[ -f "$SATISFIER" ] || { echo "satisfier wasm missing: $SATISFIER" >&2; exit 1; }

COMPOSED="$TARGET/wasi-nn-embed-ort-native-composed.wasm"
# plan-v1 compose (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-embed-ort-native@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"

echo "==> wasm-tools validate"
wasm-tools validate "$COMPOSED" >/dev/null 2>&1 || {
    echo "validation failed" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
}

echo "==> imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# Sanity — should only import wasi:* + host:onnx-runtime + host:artifact-service
UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|host:onnx-runtime|host:artifact-service|tegmentum:cognition-model-store" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "unexpected imports:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo
echo "wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"
