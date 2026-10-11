#!/usr/bin/env bash
# LLM inference bench for the ggml-webgpu-composed leg —
# drives the ggml-webgpu-consumer-harness against
# SmolLM2-135M-Instruct and emits a BENCH: line the
# aggregator can parse.
#
# The harness itself already prints a
# `BENCH: provider=ggml-webgpu-composed model=<name>
# turn1_tps=<N>` line; this script just orchestrates:
#
#   1. Ensure fixture is present (fetch if not).
#   2. Ensure consumer wasm is built for wasm32-wasip2
#      with wasi-sdk-34 + libllama linkage.
#   3. Run the harness with a fixed prompt + token budget.
#   4. Grep the BENCH line for the aggregator.

set -eu
cd "$(dirname "$0")/.."

FIXTURE_NAME="${FIXTURE_NAME:-SmolLM2-135M-Instruct-Q8_0.gguf}"
FIXTURE="fixtures/gguf/${FIXTURE_NAME}"
MAX_TOKENS="${MAX_TOKENS:-32}"
PROMPT="${PROMPT:-Explain WebGPU in one sentence.}"

if [ ! -s "$FIXTURE" ]; then
    echo "==> staging fixture via scripts/fetch-chat-model-fixture.sh"
    if [[ "$FIXTURE_NAME" == qwen* ]]; then
        FIXTURE=qwen bash scripts/fetch-chat-model-fixture.sh
    else
        bash scripts/fetch-chat-model-fixture.sh
    fi
fi

# The consumer wasm needs wasi-sdk-34 + libllama.a.  Build
# is idempotent — cargo skips if already up to date.
WASI_SDK="${WASI_SDK:-$HOME/.tegmentum/wsvm/34}"
LLAMA_LIB_DIR="${LLAMA_LIB_DIR:-/tmp/llama_link_dir_wasip2_v34}"
if [ ! -d "$LLAMA_LIB_DIR" ]; then
    echo "==> LLAMA_LIB_DIR=$LLAMA_LIB_DIR not found — see" \
         "crates/ggml-webgpu-consumer/DESIGN.md for the" \
         "libllama.a build recipe"
    exit 2
fi
if [ ! -x "$WASI_SDK/bin/clang" ]; then
    echo "==> wasi-sdk-34 not found at $WASI_SDK — see" \
         "memory [[wasi_ecosystem_bump_026_attempt]]"
    exit 2
fi

echo "==> building consumer wasm (wasi-sdk-34)"
WASI_SDK="$WASI_SDK" LLAMA_LIB_DIR="$LLAMA_LIB_DIR" \
    cargo build --target wasm32-wasip2 --release \
    -p ggml-webgpu-consumer >/dev/null

echo "==> running harness on $FIXTURE"
GGUF_PATH="$(pwd)/$FIXTURE" \
    PROMPT="$PROMPT" \
    MAX_TOKENS="$MAX_TOKENS" \
    cargo run --release -p ggml-webgpu-consumer-harness 2>&1 \
    | grep -E "^BENCH:|^\[harness\] output:" || true
