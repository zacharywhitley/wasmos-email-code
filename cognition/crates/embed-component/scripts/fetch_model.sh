#!/usr/bin/env bash
# Milestone 11 (revised) model-fetch script.
#
# Downloads nomic-embed-text-v1.5 (ONNX + tokenizer.json + configs)
# from HuggingFace into $NOMIC_MODEL_DIR (default:
# ~/git/cognition-models/nomic-embed-text-v1.5). Model bytes are NOT
# committed to this repo — fetch-not-ship policy per M11 §Q2. Rerun
# this script whenever the model needs refreshing or after a fresh
# clone.
#
# Requires `hf` (huggingface-cli) on $PATH. Install with:
#   pip install --user huggingface_hub
#
# The bundle layout after this script runs is:
#
#   $NOMIC_MODEL_DIR/
#     ├── model.onnx                 -> onnx/model.onnx  (symlink)
#     ├── tokenizer.json
#     ├── config.json
#     ├── sentence_bert_config.json
#     ├── README.md
#     ├── 1_Pooling/config.json
#     └── onnx/
#         └── model.onnx             (~522 MB)
#
# Only `model.onnx` and `tokenizer.json` are required by the M11
# pipeline (LoadedModel::load_bert_from_dir reads them from
# $NOMIC_MODEL_DIR directly). The others are useful for cross-
# referencing during debugging (config.json gives model dims;
# 1_Pooling/config.json names the pool strategy — nomic uses
# mean-pool; the README carries the license).

set -euo pipefail

DEFAULT_TARGET="${HOME}/git/cognition-models/nomic-embed-text-v1.5"
TARGET="${NOMIC_MODEL_DIR:-$DEFAULT_TARGET}"

if ! command -v hf >/dev/null 2>&1; then
    echo "error: 'hf' (huggingface-cli) not found on PATH. Install with:" >&2
    echo "  pip install --user huggingface_hub" >&2
    exit 1
fi

mkdir -p "$TARGET"

echo "==> downloading nomic-embed-text-v1.5 -> $TARGET"

# One HF download per filename group. `hf download <repo> <files...>
# --local-dir <dir>` accepts a mix of top-level files and subdir files
# (the ONNX weights live under onnx/).
hf download nomic-ai/nomic-embed-text-v1.5 \
    onnx/model.onnx \
    tokenizer.json \
    config.json \
    sentence_bert_config.json \
    README.md \
    1_Pooling/config.json \
    --local-dir "$TARGET"

# Symlink onnx/model.onnx -> model.onnx so
# `LoadedModel::load_bert_from_dir` finds it at the standard location.
# `ln -sf` overwrites any prior symlink; no-op on re-run.
ln -sf "$TARGET/onnx/model.onnx" "$TARGET/model.onnx"

echo
echo "==> done."
echo "    model.onnx      -> $(readlink "$TARGET/model.onnx" 2>/dev/null || echo "$TARGET/model.onnx")"
echo "    tokenizer.json  -> $TARGET/tokenizer.json"
echo
echo "    export NOMIC_MODEL_DIR=\"$TARGET\""
