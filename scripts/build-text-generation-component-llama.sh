#!/usr/bin/env bash
# scripts/build-text-generation-component-llama.sh — slice 5d of
# the semantic-model framework's text-generation lane.
#
# Sibling to scripts/build-text-generation-component.sh (mock
# variant). Builds `crates/cognition-text-generation-component-
# llama/` into a wasi-p2 component that:
#
#   * exports tegmentum:ai/text-generation@0.1.0
#   * imports host:llama-runtime/runtime@0.1.0 (satisfied natively
#     by cognition-llama-runtime-host on wasmtime consumers)
#   * imports wasi:filesystem (reads the GGUF from a preopen
#     mounted at /models/llm/model.gguf by default; override via
#     the MODEL_PATH wasi env var)
#
# Downstream consumers:
#   - a wasmtime host wires `cognition_llama_runtime_host::
#     add_llama_runtime_to_linker` + a wasi ctx builder with a
#     preopen of the model directory
#   - callers hand a text-generation task to the composed wasm
#     via the shipped WIT surface
#
# Requirements:
#   - cargo-component installed (`cargo install cargo-component`)
#   - wasm-tools installed (for the round-trip WIT check)
#
# Overrides:
#   TG_PROFILE=debug          (default: release)
#
# Note on the host-crate build: `cognition-llama-runtime-host`
# links llama.cpp natively, which needs Apple clang on macOS
# rather than the wasi-sdk clang the workspace normally puts
# first on PATH. Build the host crate with:
#
#   PATH="/usr/bin:/opt/homebrew/bin:/usr/local/bin" cargo build \
#     -p cognition-llama-runtime-host --release
#
# This script only builds the GUEST wasi-p2 component (needs
# wsvm's clang) — the host crate is built separately, once, and
# its .rlib is linked into whatever wasmtime consumer app plugs
# `cognition-llama-runtime-host` into its linker.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

PROFILE="${TG_PROFILE:-release}"

echo "[build-text-generation-component-llama] cargo component build --${PROFILE}"
componentize_crate cognition-text-generation-component-llama

# cargo-component emits under wasm32-wasip1/<profile>/.
BUILT_WASM="target/wasm32-wasip1/${PROFILE}/cognition_text_generation_component_llama.wasm"
if [ ! -f "$BUILT_WASM" ]; then
    echo "error: expected output not found at $BUILT_WASM" >&2
    exit 1
fi

# WIT round-trip check — the component must expose the
# text-generation export AND import host:llama-runtime.
if ! wasm-tools component wit "$BUILT_WASM" | grep -q "tegmentum:ai/text-generation"; then
    echo "error: built component does not export tegmentum:ai/text-generation" >&2
    exit 1
fi
if ! wasm-tools component wit "$BUILT_WASM" | grep -q "host:llama-runtime/runtime"; then
    echo "error: built component does not import host:llama-runtime/runtime" >&2
    exit 1
fi

mkdir -p dist
DEST="dist/text-generation.llama.wasm"
cp "$BUILT_WASM" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[build-text-generation-component-llama] wrote $DEST ($SIZE bytes)"
echo "[build-text-generation-component-llama] boundary:"
wasm-tools component wit "$DEST" | grep -E "^  (import|export)" | sed 's/^/  /'
