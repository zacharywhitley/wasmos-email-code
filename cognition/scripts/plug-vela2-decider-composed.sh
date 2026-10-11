#!/usr/bin/env bash
# Produce dist/vela2-decider.composed.wasm by plugging the
# vela2-component wasip2 artifact with inference-provider-ort
# via `wac plug`.  First stage of the two-stage browser
# composition (second stage, `compose-vela2-decide-plan.sh`,
# wraps with wasi-browser-{io,cli,clocks,fs}).
#
# The composed artifact imports `host:onnx-runtime/runtime@0.1.0`
# + `tegmentum:tokenizer/tokenizer-source@0.1.0` and exports
# `tegmentum:ai/vela2-decide` — the `vela2-decider-composed`
# world in wit/world.wit.
#
# Usage:
#     bash scripts/plug-vela2-decider-composed.sh

set -euo pipefail
cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip2/release
APP=$TARGET/vela2_component.wasm
PLUG=$TARGET/inference_provider_ort.wasm
OUT=dist/vela2-decider.composed.wasm

if [ ! -f "$APP" ] || [ ! -f "$PLUG" ]; then
    echo "==> building wasip2 components..."
    cargo build --target wasm32-wasip2 --release \
        -p vela2-component -p inference-provider-ort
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
wasm-tools component wit "$OUT" | grep -E '^  import (host|tegmentum|wasi:cli/env)' | head
echo
echo "exports:"
wasm-tools component wit "$OUT" | grep -E '^  export' | head
