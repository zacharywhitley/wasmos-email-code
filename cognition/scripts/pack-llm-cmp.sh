#!/usr/bin/env bash
# Pack a Llama-family .cognition text-generation package
# end-to-end. Companion to scripts/pack-piper-cmp.sh; uses
# one of {llama, llama-sharded, llama-gguf} depending on the
# HF repo's shape.

set -euo pipefail

cd "$(dirname "$0")/.."

COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"
# Default: TinyLlama single-shard safetensors. Good smoke
# target — small enough to fetch quickly, has HF-standard
# model_type=llama config so auto-detection picks
# LlamaTemplate. Override HF_REPO + TEMPLATE for larger
# variants (llama-sharded for 8B+, llama-gguf for TheBloke
# quantized).
HF_REPO="${HF_REPO:-TinyLlama/TinyLlama-1.1B-Chat-v1.0}"
TEMPLATE="${TEMPLATE:-llama}"
CMP_DIR="${CMP_DIR:-$HOME/git/cognition-models/llm.cognition}"
COMPOSED_WASM="${COMPOSED_WASM:-dist/text-generation.wasm}"
XET_STORE="${XET_STORE:-$HOME/.cache/cognition/xet-store}"
WORK_DIR="${WORK_DIR:-/tmp/llm-hf-fetch}"

if [ ! -x "$COGNITIONC" ]; then
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc)
fi

echo "==> fetching $HF_REPO with template=$TEMPLATE"
"$COGNITIONC" fetch-hf "$HF_REPO" --into "$WORK_DIR" --skip-existing --template "$TEMPLATE"

# The text-generation composed wasm requires framework #766
# slice 5c — cargo-component build wiring cognition-llm's
# LlamaCppBackend behind the WIT surface.
if [ -f "$COMPOSED_WASM" ]; then
    "$COGNITIONC" import-hf "$WORK_DIR" \
        --template "$TEMPLATE" \
        --into "$CMP_DIR" \
        --xet-store "$XET_STORE" \
        --composed-wasm "$COMPOSED_WASM"
else
    echo "warning: $COMPOSED_WASM missing — packing source-only CMP"
    echo "         (framework #766 slice 5c builds this)"
    "$COGNITIONC" import-hf "$WORK_DIR" \
        --template "$TEMPLATE" \
        --into "$CMP_DIR" \
        --xet-store "$XET_STORE"
fi

OUT="${OUT:-$(dirname "$CMP_DIR")/$(basename "$CMP_DIR").zip}"
"$COGNITIONC" pack "$CMP_DIR" --xet-store "$XET_STORE" --output "$OUT"
"$COGNITIONC" verify "$OUT"
ls -lh "$OUT" | awk '{print "==> archive size: " $5}'
