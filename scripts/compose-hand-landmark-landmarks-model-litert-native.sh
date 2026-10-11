#!/usr/bin/env bash
# B.3 concrete driver: compose landmarks-model-component + the
# LiteRT wasi:nn satisfier into a single wasm the host runs against
# `cognition-models/hand-landmark/landmarks-model.tflite`.
#
# Sibling of scripts/compose-hand-landmark-palm-detect-litert-native.sh.
# Same shape — flat two-component compose via plan_compose_pair;
# no model-store plug (landmarks-model reads from a
# wasi:filesystem preopen).  Native lane: host:litert-runtime
# lifts to the outer world and is satisfied by
# `wasi-nn-native-host` at run time.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

skip() { echo "SKIP compose-hand-landmark-landmarks-model-litert-native: $1" >&2; exit 0; }

[ -x "$COGNITIONC" ] || {
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) || \
        skip "cognitionc build failed"
}

echo "==> cargo component build (landmarks-model-component, wasi-nn-litert-component)"
componentize_crate landmarks-model-component
componentize_crate wasi-nn-litert-component

SMOKE="$TARGET/landmarks_model_component.wasm"
SATISFIER="$TARGET/wasi_nn_litert_component.wasm"

for f in "$SMOKE" "$SATISFIER"; do
    [ -f "$f" ] || { echo "error: missing component: $f" >&2; exit 1; }
done

# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
COMPOSED="$TARGET/hand-landmark-landmarks-model-litert-native-composed.wasm"
plan_compose_pair \
    --package cognition:hand-landmark-landmarks-model-litert@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"

echo "==> composed remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# Expected outer imports mirror the palm-detect sibling:
#   wasi:*, host:litert-runtime, wasmos:image (optional),
#   tegmentum:cognition-vision/types
UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | \
    grep -v -E "wasi:|host:litert-runtime|wasmos:image|tegmentum:cognition-vision/types" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo "done."
