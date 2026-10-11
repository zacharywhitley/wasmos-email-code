#!/usr/bin/env bash
# Produce dist/vela2-decoder-llama-cpp.composed.wasm by plugging
# vela2-decoder-component with llama-cpp-llm-runtime-component
# via `wac plug`.
#
# The composed artifact imports `host:llama-runtime/runtime@0.1.0`
# + `tegmentum:tokenizer/tokenizer-source@0.1.0` and exports
# `tegmentum:ai/vela2-decide`.  Satisfy host:llama-runtime at
# the wasmtime layer via
# `cognition_llama_runtime_host::add_llama_runtime_to_linker`
# — see `crates/vela2-decoder-component/tests/composed_llama_cpp.rs`.
#
# Usage:
#     bash scripts/plug-vela2-decoder-llama-cpp.sh

set -euo pipefail
cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip2/release
APP=$TARGET/vela2_decoder_component.wasm
PLUG=$TARGET/llama_cpp_llm_runtime_component.wasm
OUT=dist/vela2-decoder-llama-cpp.composed.wasm

if [ ! -f "$APP" ] || [ ! -f "$PLUG" ]; then
    echo "==> building wasip2 components..."
    cargo build --target wasm32-wasip2 --release \
        -p vela2-decoder-component -p llama-cpp-llm-runtime-component
fi

mkdir -p dist
echo "==> wac plug ($(basename "$PLUG")) -> ($(basename "$APP"))"
wac plug --plug "$PLUG" "$APP" -o "$OUT"
wasm-tools validate "$OUT"

echo
echo "wrote $OUT"
ls -lh "$OUT"
echo
echo "imports:"
wasm-tools component wit "$OUT" | grep -E '^  import (host|tegmentum)' | head
echo
echo "exports:"
wasm-tools component wit "$OUT" | grep -E '^  export' | head
