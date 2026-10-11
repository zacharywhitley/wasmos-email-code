#!/usr/bin/env bash
# B.3 concrete driver — ORT satisfier lane.
#
# Sibling of scripts/compose-hand-landmark-palm-detect-ort-native.sh.
# Substitutes wasi-nn-ort-component for wasi-nn-litert-component so
# the composed guest is satisfied by the shared ORT host at run
# time (via wasi-nn-native-host's `host:onnx-runtime@0.1.0`
# primitive) against a MediaPipe → ONNX export of hand_landmark.
#
# Enables the third model-side unblock enumerated in the B.3 status
# row of docs/framework-roadmap.md.  Runs to completion when the
# ONNX export lands at
# `cognition-models/hand-landmark/landmarks-model.onnx` — no
# framework changes required past this compose.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

skip() { echo "SKIP compose-hand-landmark-landmarks-model-ort-native: $1" >&2; exit 0; }

[ -x "$COGNITIONC" ] || {
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) || \
        skip "cognitionc build failed"
}

echo "==> cargo component build (landmarks-model-component, wasi-nn-ort-component)"
componentize_crate landmarks-model-component
componentize_crate wasi-nn-ort-component

SMOKE="$TARGET/landmarks_model_component.wasm"
SATISFIER="$TARGET/wasi_nn_ort_component.wasm"

for f in "$SMOKE" "$SATISFIER"; do
    [ -f "$f" ] || { echo "error: missing component: $f" >&2; exit 1; }
done

# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
COMPOSED="$TARGET/hand-landmark-landmarks-model-ort-native-composed.wasm"
plan_compose_pair \
    --package cognition:hand-landmark-landmarks-model-ort@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"

echo "==> composed remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# Expected outer imports mirror the palm-detect sibling:
#   wasi:*, host:onnx-runtime, wasmos:image (optional),
#   tegmentum:cognition-vision/types
UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | \
    grep -v -E "wasi:|host:onnx-runtime|wasmos:image|tegmentum:cognition-vision/types" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo "done."
