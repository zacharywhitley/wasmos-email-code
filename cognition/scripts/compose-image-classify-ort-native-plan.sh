#!/usr/bin/env bash
# Category-B (task #1164) migration: image-classify-ort-native
# through plan-v1. Sibling of scripts/compose-image-classify-executorch-native-plan.sh.
#
# Native lane — the ORT satisfier's `host:onnx-runtime` import lifts
# to the outer world; wasi-nn-native-host provides it at bench time.
# Same output path as the legacy wac plug script so
# bench-native-wasi-nn-image-classify-ort.sh picks up the artifact
# unchanged.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

skip() { echo "SKIP compose-image-classify-ort-native-plan: $1" >&2; exit 0; }

[ -x "$COGNITIONC" ] || {
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) || \
        skip "cognitionc build failed"
}

echo "==> cargo component build (smoke, ORT satisfier)"
componentize_crate wasi-nn-image-classify-smoke
componentize_crate wasi-nn-ort-component

SMOKE="$TARGET/wasi_nn_image_classify_smoke.wasm"
SATISFIER="$TARGET/wasi_nn_ort_component.wasm"
MODEL_STORE="${MODEL_STORE:-$HOME/git/xet-wasm/target/wasm32-wasip1/release/cognition_model_component.wasm}"

for f in "$SMOKE" "$SATISFIER" "$MODEL_STORE"; do
    [ -f "$f" ] || { echo "error: missing component: $f" >&2; exit 1; }
done

# wasmos-compose via plan_compose_pair. The helper stages the smoke +
# 2 sibling plugs into a per-package tmp dir, digests them, generates
# the plan-v1 flat-spread pipeline.wac + cognition.toml, and drives
# cognitionc plan + submit-plan. No wac fallback — if wasmos-compose
# can't compose this shape, the helper hard-fails with an actionable
# diagnostic naming the two known upstream bug classes.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
COMPOSED="$TARGET/wasi-nn-image-classify-ort-native-composed.wasm"
plan_compose_pair \
    --package cognition:image-classify-ort-native@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --plug model-store="$MODEL_STORE" \
    --output "$COMPOSED"

# Also stage under the xnnpack variant's output path (same artifact —
# the EP flip is a bench-time env var flip, not a compose-time choice).
cp -f "$COMPOSED" "$TARGET/wasi-nn-image-classify-ort-native-xnnpack-composed.wasm"
cp -f "$COMPOSED" "$TARGET/wasi-nn-image-classify-ort-native-coreml-composed.wasm"

echo "==> composed remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | \
    grep -v -E "wasi:|host:onnx-runtime|wasmos:image|tegmentum:cognition-model-store" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo "done. bench: bash scripts/bench-native-wasi-nn-image-classify-ort.sh"
