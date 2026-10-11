#!/usr/bin/env bash
# B.3 concrete driver: compose palm-detect-component + the LiteRT
# wasi:nn satisfier into a single wasm the host runs against
# `cognition-models/hand-landmark/palm-detect.tflite`.
#
# Structural sibling of the wasi-nn-image-classify-litert-native
# compose (which shares the same wasi-nn-litert-component satisfier).
# The palm-detect component itself has no model-store import —
# it reads directly from a wasi:filesystem preopen — so this
# compose is a simpler pair (smoke + satisfier) than the
# image-classify native lanes.
#
# Native lane: the satisfier's `host:litert-runtime` import lifts
# to the outer world; the host that runs the composed .wasm
# satisfies it via `wasi-nn-native-host` at run time.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

skip() { echo "SKIP compose-hand-landmark-palm-detect-litert-native: $1" >&2; exit 0; }

[ -x "$COGNITIONC" ] || {
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) || \
        skip "cognitionc build failed"
}

echo "==> cargo component build (palm-detect-component, wasi-nn-litert-component)"
componentize_crate palm-detect-component
componentize_crate wasi-nn-litert-component

SMOKE="$TARGET/palm_detect_component.wasm"
SATISFIER="$TARGET/wasi_nn_litert_component.wasm"

for f in "$SMOKE" "$SATISFIER"; do
    [ -f "$f" ] || { echo "error: missing component: $f" >&2; exit 1; }
done

# wasmos-compose via plan_compose_pair.  Same shape as the
# image-classify-litert-native lane; palm-detect-component
# takes the smoke slot, wasi-nn-litert-component takes the
# satisfier slot.  No model-store plug — palm-detect reads
# from a wasi:filesystem preopen.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
COMPOSED="$TARGET/hand-landmark-palm-detect-litert-native-composed.wasm"
plan_compose_pair \
    --package cognition:hand-landmark-palm-detect-litert@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"

echo "==> composed remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# Expected outer imports: wasi:*, host:litert-runtime, wasmos:image
# (the pure-Rust bilinear resize runs inside palm-detect but the
# component still declares its wasmos:image dep by convention on
# the vision-shape interface).
# Expected outer imports:
#   wasi:*                              — host wasi:preview2
#   host:litert-runtime/runtime@0.1.0   — LiteRT native satisfier
#   wasmos:image (optional)             — pure-Rust preprocessing today
#   tegmentum:cognition-vision/types@1.0.0
#                                       — shared vision types (image,
#                                         detection, etc.); host
#                                         provides the type identity
UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | \
    grep -v -E "wasi:|host:litert-runtime|wasmos:image|tegmentum:cognition-vision/types" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo "done."
echo "run: bash scripts/compose-hand-landmark-landmarks-model-litert-native.sh"
echo "     for the sibling landmarks-model composed guest."
