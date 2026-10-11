#!/usr/bin/env bash
# Pack a Whisper .cognition package end-to-end.
#
# Companion to scripts/pack-piper-cmp.sh (which pioneered
# the pattern on piper). Uses cognitionc's fetch-hf +
# import-hf --template whisper + pack pipeline to produce a
# runnable whisper.cognition archive from an HF Whisper repo.
#
# Requires:
#   1. cognitionc built at ~/git/xet-wasm/target/debug/cognitionc
#      (or COGNITIONC env var pointing elsewhere)
#   2. dist/whisper-ort.wasm — the composed whisper wasm.
#      NOT YET SHIPPED: framework #767 slice 2 wires
#      whisper-ort-composed-host; slice 3 exposes the
#      composed wasm at dist/whisper-ort.wasm. Until then
#      this script prints a warning + packs a source-only
#      CMP (no composed/pipeline.wasm entry).

set -euo pipefail

cd "$(dirname "$0")/.."

COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"
# Default HF repo — the transformers.js Xenova export has the
# ONNX encoder/decoder under `onnx/`, matching the shape the
# Whisper template consumes. `openai/whisper-tiny` upstream is
# PyTorch-native + doesn't ship ONNX files; `optimum/whisper-*`
# lands them at repo root and doesn't match today's template.
HF_REPO="${HF_REPO:-Xenova/whisper-tiny.en}"
CMP_DIR="${CMP_DIR:-$HOME/git/cognition-models/whisper.cognition}"
COMPOSED_WASM="${COMPOSED_WASM:-dist/whisper-ort.wasm}"
XET_STORE="${XET_STORE:-$HOME/.cache/cognition/xet-store}"
WORK_DIR="${WORK_DIR:-/tmp/whisper-hf-fetch}"

if [ ! -x "$COGNITIONC" ]; then
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc)
fi

echo "==> fetching $HF_REPO"
"$COGNITIONC" fetch-hf "$HF_REPO" --into "$WORK_DIR" --skip-existing

if [ -f "$COMPOSED_WASM" ]; then
    echo "==> importing with composed wasm"
    "$COGNITIONC" import-hf "$WORK_DIR" \
        --template whisper \
        --into "$CMP_DIR" \
        --xet-store "$XET_STORE" \
        --composed-wasm "$COMPOSED_WASM"
else
    echo "warning: $COMPOSED_WASM missing — packing source-only CMP"
    echo "         (framework #767 slice 2 wires whisper-ort composed wasm)"
    "$COGNITIONC" import-hf "$WORK_DIR" \
        --template whisper \
        --into "$CMP_DIR" \
        --xet-store "$XET_STORE"
fi

OUT="${OUT:-$(dirname "$CMP_DIR")/$(basename "$CMP_DIR").zip}"
echo "==> cognitionc pack $CMP_DIR -> $OUT"
"$COGNITIONC" pack "$CMP_DIR" --xet-store "$XET_STORE" --output "$OUT"
echo
"$COGNITIONC" verify "$OUT" || {
    echo "error: verify failed on $OUT" >&2
    exit 1
}
ls -lh "$OUT" | awk '{print "==> archive size: " $5}'
