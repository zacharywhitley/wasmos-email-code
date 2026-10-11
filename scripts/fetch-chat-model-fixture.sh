#!/usr/bin/env bash
# Download chat-model fixtures used by
# ggml-webgpu-consumer-harness's MULTI_TURN mode + the
# openai-server integration.  Skips fixtures already present.
#
# Fixtures:
#   SmolLM2-135M-Instruct-Q8_0.gguf (138 MB, ChatML) — smallest
#     well-behaved instruct GGUF; validates the ChatML render.
#   qwen2.5-0.5b-instruct-q8_0.gguf (644 MB, ChatML) — coherent
#     responses to reasoning-style prompts; validates Rev 3
#     template detection at scale.
#
# Set FIXTURE=smollm|qwen to pick one; default: smollm.
set -eu
cd "$(dirname "$0")/.."
FIXTURE="${FIXTURE:-smollm}"
case "$FIXTURE" in
    smollm)
        REPO="bartowski/SmolLM2-135M-Instruct-GGUF"
        FILE="SmolLM2-135M-Instruct-Q8_0.gguf"
        ;;
    qwen)
        REPO="Qwen/Qwen2.5-0.5B-Instruct-GGUF"
        FILE="qwen2.5-0.5b-instruct-q8_0.gguf"
        ;;
    llama3)
        # Llama-3.2-1B-Instruct, Q4_K_M (~800 MB).  Uses the
        # Llama-3-Instruct chat template family with
        # `<|start_header_id|>...<|end_header_id|>` delimiters.
        REPO="bartowski/Llama-3.2-1B-Instruct-GGUF"
        FILE="Llama-3.2-1B-Instruct-Q4_K_M.gguf"
        ;;
    *)
        echo "unknown FIXTURE=$FIXTURE (want smollm | qwen | llama3)" >&2
        exit 1
        ;;
esac
TARGET="fixtures/gguf/$FILE"
if [ -s "$TARGET" ]; then
    echo "$TARGET already present ($(du -h "$TARGET" | cut -f1))"
    exit 0
fi
mkdir -p fixtures/gguf
if command -v hf >/dev/null 2>&1; then
    hf download "$REPO" "$FILE" --local-dir fixtures/gguf/
elif command -v huggingface-cli >/dev/null 2>&1; then
    huggingface-cli download "$REPO" "$FILE" --local-dir fixtures/gguf/
else
    URL="https://huggingface.co/$REPO/resolve/main/$FILE"
    curl -L -o "$TARGET" "$URL"
fi
echo "staged $TARGET"
