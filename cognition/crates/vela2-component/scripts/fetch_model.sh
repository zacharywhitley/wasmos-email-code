#!/usr/bin/env bash
# Fetches vllm-sr/Vela-2.0-0.3B — ModernBERT encoder exported to
# ONNX (fp16 ~ 623 MB, fp32 ~ 1.24 GB) + tokenizer + calibration
# into $VELA2_MODEL_DIR (default:
# ~/git/cognition-models/vela-2.0-0.3b).  Fetch-not-ship policy —
# model bytes are NOT committed to this repo.
#
# Requires `hf` (huggingface-cli) on $PATH:
#   pip install --user huggingface_hub
#
# Bundle layout after this script runs:
#   $VELA2_MODEL_DIR/
#     ├── onnx/model_fp16.onnx           (default fp16 encoder, 623 MB)
#     ├── tokenizer.json
#     ├── special_tokens_map.json
#     ├── tokenizer_config.json
#     ├── config.json
#     ├── calibration.json               (per-schema thresholds)
#     ├── pii_calibration_fit.json       (PII span fit)
#     ├── MODEL_MANIFEST.json
#     └── README.md
#
# Pass --fp32 to also pull `onnx/model.onnx` (full fp32, 1.24 GB).
# Pass --with-decoder to also fetch Vela-2.0-0.8B / 4B / 9B decoder
# variants (Qwen3.5 backbone, slot W-decoder in the plan).

set -euo pipefail

DEFAULT_TARGET="${HOME}/git/cognition-models/vela-2.0-0.3b"
TARGET="${VELA2_MODEL_DIR:-$DEFAULT_TARGET}"
FP32=0
WITH_DECODER=0

for arg in "$@"; do
    case "$arg" in
        --fp32) FP32=1 ;;
        --with-decoder) WITH_DECODER=1 ;;
        *) echo "unknown arg: $arg" >&2; exit 2 ;;
    esac
done

if ! command -v hf >/dev/null 2>&1; then
    echo "error: 'hf' (huggingface-cli) not found on PATH. Install with:" >&2
    echo "  pip install --user huggingface_hub" >&2
    exit 1
fi

mkdir -p "$TARGET"
echo "==> downloading vllm-sr/Vela-2.0-0.3B -> $TARGET"

FILES=(
    onnx/model_fp16.onnx
    tokenizer.json
    special_tokens_map.json
    tokenizer_config.json
    config.json
    calibration.json
    pii_calibration_fit.json
    MODEL_MANIFEST.json
    README.md
)
if [ "$FP32" = "1" ]; then
    FILES+=(onnx/model.onnx)
fi

hf download vllm-sr/Vela-2.0-0.3B "${FILES[@]}" --local-dir "$TARGET"

if [ "$WITH_DECODER" = "1" ]; then
    DECODER_TARGET="${TARGET%/*}/vela-2.0-0.8b"
    mkdir -p "$DECODER_TARGET"
    echo "==> downloading vllm-sr/Vela-2.0-0.8B -> $DECODER_TARGET"
    hf download vllm-sr/Vela-2.0-0.8B \
        model.safetensors model.safetensors.index.json \
        config.json tokenizer.json tokenizer_config.json \
        special_tokens_map.json MODEL_MANIFEST.json calibration.json \
        broad_head.safetensors \
        --local-dir "$DECODER_TARGET"
fi

echo
echo "==> done."
echo "    export VELA2_MODEL_DIR=\"$TARGET\""
echo "    files:"
du -sh "$TARGET"/* 2>/dev/null | sed 's/^/      /'
