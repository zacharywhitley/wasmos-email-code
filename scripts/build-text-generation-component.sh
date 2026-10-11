#!/usr/bin/env bash
# scripts/build-text-generation-component.sh — slice 5c of the
# semantic-model framework (queue #5). Builds
# `crates/cognition-text-generation-component/` into a wasi-p2
# component via cargo-component, exporting
# `tegmentum:ai/text-generation@0.1.0`.
#
# Slice 5b shipped the Rust trait + MockBackend + WIT + auto-
# generated bindings. Slice 5c (this script) wires the
# cargo-component build that produces the actual .wasm and
# stages it under `dist/` so downstream consumers (cognitionc
# pack targets, WasmosBrowserInvoker demos) can `wac plug`
# against it without hunting through `target/`.
#
# Slice 5d (future) swaps MockBackend for cognition-llm's real
# LlamaCppBackend behind a `host:llama-runtime@0.1.0` import;
# that requires the host-side runtime wiring to land first (see
# docs/spec/cognition-llm-runtime.md §60 host-provided
# inference).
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

echo "[build-text-generation-component] cargo component build --${PROFILE}"
componentize_crate cognition-text-generation-component

# cargo-component emits under wasm32-wasip1/<profile>/ (the
# component-model machinery wraps a wasip1 core module).
BUILT_WASM="target/wasm32-wasip1/${PROFILE}/cognition_text_generation_component.wasm"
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
DEST="dist/text-generation.mock.wasm"
cp "$BUILT_WASM" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[build-text-generation-component] wrote $DEST ($SIZE bytes)"
echo "[build-text-generation-component] exports:"
wasm-tools component wit "$DEST" | grep "^  export" | sed 's/^/  /'
