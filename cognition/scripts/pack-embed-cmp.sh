#!/usr/bin/env bash
# Pack a BERT-family embedding .cognition package end-to-end.
# Companion to scripts/pack-piper-cmp.sh; uses the
# bert-encoder template on an HF-standard sentence-
# transformers repo.

set -euo pipefail

cd "$(dirname "$0")/.."

COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"
HF_REPO="${HF_REPO:-sentence-transformers/all-MiniLM-L6-v2}"
CMP_DIR="${CMP_DIR:-$HOME/git/cognition-models/embed.cognition}"
COMPOSED_WASM="${COMPOSED_WASM:-dist/embed.wasm}"
XET_STORE="${XET_STORE:-$HOME/.cache/cognition/xet-store}"
WORK_DIR="${WORK_DIR:-/tmp/embed-hf-fetch}"

if [ ! -x "$COGNITIONC" ]; then
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc)
fi

echo "==> fetching $HF_REPO"
"$COGNITIONC" fetch-hf "$HF_REPO" --into "$WORK_DIR" --skip-existing

# BERT-family repos ship model.onnx via optimum-onnx exports.
# Not every HF repo has an ONNX export — HF_REPO chosen must
# provide one (sentence-transformers/all-MiniLM-L6-v2 does).
if [ -f "$COMPOSED_WASM" ]; then
    "$COGNITIONC" import-hf "$WORK_DIR" \
        --template bert-encoder \
        --into "$CMP_DIR" \
        --xet-store "$XET_STORE" \
        --composed-wasm "$COMPOSED_WASM"
else
    echo "warning: $COMPOSED_WASM missing — packing source-only CMP"
    "$COGNITIONC" import-hf "$WORK_DIR" \
        --template bert-encoder \
        --into "$CMP_DIR" \
        --xet-store "$XET_STORE"
fi

OUT="${OUT:-$(dirname "$CMP_DIR")/$(basename "$CMP_DIR").zip}"
"$COGNITIONC" pack "$CMP_DIR" --xet-store "$XET_STORE" --output "$OUT"
"$COGNITIONC" verify "$OUT"
ls -lh "$OUT" | awk '{print "==> archive size: " $5}'
