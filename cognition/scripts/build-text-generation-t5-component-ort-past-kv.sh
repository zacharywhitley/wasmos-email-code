#!/usr/bin/env bash
# scripts/build-text-generation-t5-component-ort-past-kv.sh —
# slice 4.5 of the T5 roadmap. Builds
# `crates/cognition-t5-component-ort-past-kv/` into a wasi-p2
# component via cargo-component, exporting the standard
# `tegmentum:ai/text-generation@0.1.0` interface but running
# T5's split self/cross-attention KV cache across THREE
# host:onnx-runtime sessions (vs slice 4's two).
#
# Sibling of build-text-generation-t5-component-ort.sh (slice
# 4, no cache). Same WIT surface + same hf:tokenizers import
# — pack manifests substitute one for the other by path.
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

echo "[build-text-generation-t5-component-ort-past-kv] cargo component build --${PROFILE}"
componentize_crate cognition-t5-component-ort-past-kv

BUILT_WASM="target/wasm32-wasip1/${PROFILE}/cognition_t5_component_ort_past_kv.wasm"
if [ ! -f "$BUILT_WASM" ]; then
    echo "error: expected output not found at $BUILT_WASM" >&2
    exit 1
fi

WIT_OUT=$(wasm-tools component wit "$BUILT_WASM")
for needle in "tegmentum:ai/text-generation" "host:onnx-runtime" "tegmentum:tokenizer"; do
    if ! echo "$WIT_OUT" | grep -q "$needle"; then
        echo "error: built component does not carry $needle" >&2
        exit 1
    fi
done

mkdir -p dist
DEST="dist/text-generation.t5.past-kv.wasm"
cp "$BUILT_WASM" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[build-text-generation-t5-component-ort-past-kv] wrote $DEST ($SIZE bytes)"
echo "[build-text-generation-t5-component-ort-past-kv] imports + exports:"
wasm-tools component wit "$DEST" | grep -E "^  (import|export)" | sed 's/^/  /'
