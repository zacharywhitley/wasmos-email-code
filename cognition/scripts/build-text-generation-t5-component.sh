#!/usr/bin/env bash
# scripts/build-text-generation-t5-component.sh — slice 3 of the
# T5 roadmap. Builds `crates/cognition-t5-component/` into a
# wasi-p2 component via cargo-component, exporting the standard
# `tegmentum:ai/text-generation@0.1.0` interface.
#
# Sibling of scripts/build-text-generation-component.sh (the
# llama-cpp mock component). Both produce components that
# export the same WIT interface, so a composed pipeline can
# substitute either behind the same T5-shaped capability with
# zero rewire on the caller side.
#
# Slice 3 is MockT5Backend only — no host imports needed.
# Slice 4 (planned) swaps MockT5Backend for OrtT5Backend
# behind `host:onnx-runtime@0.1.0`, analogous to the llama
# slice-5d migration.
#
# Requirements:
#   - cargo-component installed (`cargo install cargo-component`)
#   - wasm-tools installed (for the round-trip WIT check)
#
# Overrides:
#   TG_PROFILE=debug  (default: release)  — cargo profile

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

PROFILE="${TG_PROFILE:-release}"

echo "[build-text-generation-t5-component] cargo component build --${PROFILE}"
componentize_crate cognition-t5-component

# cargo-component emits under wasm32-wasip1/<profile>/.
BUILT_WASM="target/wasm32-wasip1/${PROFILE}/cognition_t5_component.wasm"
if [ ! -f "$BUILT_WASM" ]; then
    echo "error: expected output not found at $BUILT_WASM" >&2
    exit 1
fi

# WIT round-trip check — the component must expose the
# text-generation export at the outer world.
if ! wasm-tools component wit "$BUILT_WASM" | grep -q "tegmentum:ai/text-generation"; then
    echo "error: built component does not export tegmentum:ai/text-generation" >&2
    exit 1
fi

mkdir -p dist
DEST="dist/text-generation.t5.mock.wasm"
cp "$BUILT_WASM" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[build-text-generation-t5-component] wrote $DEST ($SIZE bytes)"
echo "[build-text-generation-t5-component] exports:"
wasm-tools component wit "$DEST" | grep "^  export" | sed 's/^/  /'
