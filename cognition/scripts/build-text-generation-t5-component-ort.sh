#!/usr/bin/env bash
# scripts/build-text-generation-t5-component-ort.sh — slice 4
# of the T5 roadmap. Builds
# `crates/cognition-t5-component-ort/` into a wasi-p2
# component via cargo-component, exporting the standard
# `tegmentum:ai/text-generation@0.1.0` interface but routing:
#
#   * session.load + session.run through host:onnx-runtime
#     (encoder + decoder graphs)
#   * encode / decode through tegmentum:tokenizer@0.1.0
#     (stringcheese's canonical tokenizer WIT; a
#     stringcheese pack component satisfies the import at
#     compose time via wasmos plan-v1 — NOT wac plug)
#
# instead of the in-guest MockT5Backend.
#
# Sibling of build-text-generation-t5-component.sh (slice 3,
# mock). Same WIT surface as the mock — pack manifests
# substitute one for the other by path.
#
# Requirements:
#   - cargo-component installed
#   - wasm-tools installed (for the round-trip WIT check)
#
# Overrides:
#   TG_PROFILE=debug  (default: release)  — cargo profile

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

PROFILE="${TG_PROFILE:-release}"

echo "[build-text-generation-t5-component-ort] cargo component build --${PROFILE}"
componentize_crate cognition-t5-component-ort

BUILT_WASM="target/wasm32-wasip1/${PROFILE}/cognition_t5_component_ort.wasm"
if [ ! -f "$BUILT_WASM" ]; then
    echo "error: expected output not found at $BUILT_WASM" >&2
    exit 1
fi

# WIT round-trip: the export must be present AND both host
# imports must be there.
WIT_OUT=$(wasm-tools component wit "$BUILT_WASM")
if ! echo "$WIT_OUT" | grep -q "tegmentum:ai/text-generation"; then
    echo "error: built component does not export tegmentum:ai/text-generation" >&2
    exit 1
fi
if ! echo "$WIT_OUT" | grep -q "host:onnx-runtime"; then
    echo "error: built component does not import host:onnx-runtime" >&2
    exit 1
fi
if ! echo "$WIT_OUT" | grep -q "tegmentum:tokenizer"; then
    echo "error: built component does not import tegmentum:tokenizer" >&2
    exit 1
fi

mkdir -p dist
DEST="dist/text-generation.t5.wasm"
cp "$BUILT_WASM" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[build-text-generation-t5-component-ort] wrote $DEST ($SIZE bytes)"
echo "[build-text-generation-t5-component-ort] imports + exports:"
wasm-tools component wit "$DEST" | grep -E "^  (import|export)" | sed 's/^/  /'
