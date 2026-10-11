#!/usr/bin/env bash
# scripts/build-image-classification-vit-component.sh — slice 3
# of the ViT roadmap. Builds
# `crates/cognition-vit-component/` into a wasi-p2 component
# via cargo-component, exporting a new
# `tegmentum:ai/image-classification@0.1.0` interface.
#
# Sibling of build-text-generation-*-component.sh scripts.
# Slice 3 is MockViTBackend only — no host imports needed.
# Slice 4 (planned) swaps MockViTBackend for OrtViTBackend
# behind `host:onnx-runtime@0.1.0`.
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

echo "[build-image-classification-vit-component] cargo component build --${PROFILE}"
componentize_crate cognition-vit-component

BUILT_WASM="target/wasm32-wasip1/${PROFILE}/cognition_vit_component.wasm"
if [ ! -f "$BUILT_WASM" ]; then
    echo "error: expected output not found at $BUILT_WASM" >&2
    exit 1
fi

if ! wasm-tools component wit "$BUILT_WASM" | grep -q "tegmentum:ai/image-classification"; then
    echo "error: built component does not export tegmentum:ai/image-classification" >&2
    exit 1
fi

mkdir -p dist
DEST="dist/image-classification.vit.mock.wasm"
cp "$BUILT_WASM" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[build-image-classification-vit-component] wrote $DEST ($SIZE bytes)"
echo "[build-image-classification-vit-component] exports:"
wasm-tools component wit "$DEST" | grep "^  export" | sed 's/^/  /'
