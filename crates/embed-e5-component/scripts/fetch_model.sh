#!/usr/bin/env bash
# Milestone 12 model-fetch script for the second embed implementation.
#
# Downloads intfloat/e5-small-v2 (ONNX + tokenizer.json + configs)
# from HuggingFace into $E5_MODEL_DIR (default:
# ~/git/cognition-models/e5-small-v2). Model bytes are NOT committed
# to this repo — same fetch-not-ship policy as M11's nomic bundle.
# Rerun this script whenever the model needs refreshing or after a
# fresh clone.
#
# Requires `hf` (huggingface-cli) on $PATH. Install with:
#   pip install --user huggingface_hub
#
# The bundle layout after this script runs is:
#
#   $E5_MODEL_DIR/
#     ├── model.onnx                 (~133 MB, top-level in repo)
#     ├── tokenizer.json
#     ├── config.json
#     ├── sentence_bert_config.json
#     ├── README.md
#     └── 1_Pooling/config.json
#
# Only `model.onnx` and `tokenizer.json` are required by the M12
# pipeline (LoadedModel::load_bert_from_dir reads them from
# $E5_MODEL_DIR directly). The others are useful for cross-referencing
# during debugging (config.json gives model dims;
# 1_Pooling/config.json names the pool strategy — e5 uses
# mean-pool per its `pooling_mode_mean_tokens: true`; the README
# carries the MIT license).
#
# NOTE: intfloat/e5-small-v2 differs from nomic-ai/nomic-embed-text-v1.5
# in that model.onnx lives at the top level of the repo (not under
# `onnx/`), so no symlink is needed.

set -euo pipefail

DEFAULT_TARGET="${HOME}/git/cognition-models/e5-small-v2"
TARGET="${E5_MODEL_DIR:-$DEFAULT_TARGET}"

if ! command -v hf >/dev/null 2>&1; then
    echo "error: 'hf' (huggingface-cli) not found on PATH. Install with:" >&2
    echo "  pip install --user huggingface_hub" >&2
    exit 1
fi

mkdir -p "$TARGET"

echo "==> downloading intfloat/e5-small-v2 -> $TARGET"

# One HF download per filename group. `hf download <repo> <files...>
# --local-dir <dir>` accepts a mix of top-level files and subdir files
# (the ONNX weights live under onnx/).
hf download intfloat/e5-small-v2 \
    model.onnx \
    tokenizer.json \
    config.json \
    sentence_bert_config.json \
    README.md \
    1_Pooling/config.json \
    --local-dir "$TARGET"

echo
echo "==> done."
echo "    model.onnx      -> $TARGET/model.onnx"
echo "    tokenizer.json  -> $TARGET/tokenizer.json"
echo
echo "    export E5_MODEL_DIR=\"$TARGET\""
