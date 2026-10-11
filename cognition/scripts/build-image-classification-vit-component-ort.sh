#!/usr/bin/env bash
# scripts/build-image-classification-vit-component-ort.sh —
# slice 4 of the ViT roadmap. Builds
# `crates/cognition-vit-component-ort/` into a wasi-p2
# component via cargo-component, exporting the standard
# `tegmentum:ai/image-classification@0.1.0` interface but
# routing session.load + session.run through
# `host:onnx-runtime@0.1.0` instead of the in-guest mock.
#
# Sibling of build-image-classification-vit-component.sh
# (slice 3, mock). Same WIT surface — pack manifests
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

echo "[build-image-classification-vit-component-ort] cargo component build --${PROFILE}"
componentize_crate cognition-vit-component-ort

BUILT_WASM="target/wasm32-wasip1/${PROFILE}/cognition_vit_component_ort.wasm"
if [ ! -f "$BUILT_WASM" ]; then
    echo "error: expected output not found at $BUILT_WASM" >&2
    exit 1
fi

# WIT round-trip: the export must be present AND
# host:onnx-runtime must be imported.
if ! wasm-tools component wit "$BUILT_WASM" | grep -q "tegmentum:ai/image-classification"; then
    echo "error: built component does not export tegmentum:ai/image-classification" >&2
    exit 1
fi
if ! wasm-tools component wit "$BUILT_WASM" | grep -q "host:onnx-runtime"; then
    echo "error: built component does not import host:onnx-runtime" >&2
    exit 1
fi

mkdir -p dist
DEST="dist/image-classification.vit.wasm"
cp "$BUILT_WASM" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[build-image-classification-vit-component-ort] wrote $DEST ($SIZE bytes)"
echo "[build-image-classification-vit-component-ort] imports + exports:"
wasm-tools component wit "$DEST" | grep -E "^  (import|export)" | sed 's/^/  /'
