#!/usr/bin/env bash
# Category-B (task #1164) migration: image-classify-executorch-native
# through plan-v1 (wasmos-compose). Sibling of
# scripts/compose-image-classify-ort-native-plan.sh.
#
# Native lane — the executorch satisfier's `host:executorch-runtime`
# import lifts to the outer world; wasi-nn-native-host provides it at
# bench time. Same output path as the legacy wac plug script so
# bench-native-wasi-nn-image-classify-executorch.sh picks up the
# artifact unchanged.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

skip() { echo "SKIP compose-image-classify-executorch-native-plan: $1" >&2; exit 0; }

[ -x "$COGNITIONC" ] || {
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) || \
        skip "cognitionc build failed"
}

echo "==> cargo component build (smoke, executorch-satisfier)"
componentize_crate wasi-nn-image-classify-smoke
componentize_crate wasi-nn-executorch-component

SMOKE="$TARGET/wasi_nn_image_classify_smoke.wasm"
SATISFIER="$TARGET/wasi_nn_executorch_component.wasm"
MODEL_STORE="${MODEL_STORE:-$HOME/git/xet-wasm/target/wasm32-wasip1/release/cognition_model_component.wasm}"

for f in "$SMOKE" "$SATISFIER" "$MODEL_STORE"; do
    [ -f "$f" ] || { echo "error: missing component: $f" >&2; exit 1; }
done

# wasmos-compose via plan_compose_pair. See the sibling ort-native
# script for the fallback story — this helper hard-fails when the two
# known upstream bug classes hit, so a broken row surfaces as an
# actionable diagnostic instead of a silent wac fallback.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
COMPOSED="$TARGET/wasi-nn-image-classify-executorch-composed.wasm"
plan_compose_pair \
    --package cognition:image-classify-executorch-native@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --plug model-store="$MODEL_STORE" \
    --output "$COMPOSED"

echo "==> composed remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | \
    grep -v -E "wasi:|host:executorch-runtime|wasmos:image|tegmentum:cognition-model-store" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo "done. bench: bash scripts/bench-native-wasi-nn-image-classify-executorch.sh"
