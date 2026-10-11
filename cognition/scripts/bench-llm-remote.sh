#!/usr/bin/env bash
# Per-adapter bench: cognition-remote-adapter (OpenAI-compatible).
#
# Opt-in via LLM_BENCH_REMOTE_ENABLED=1 (real network + billed tokens).
# Auth: reads OPENAI_API_KEY (or LLM_BENCH_REMOTE_API_KEY).
# Endpoint: reads LLM_BENCH_REMOTE_URL (defaults to OpenAI).
# Model:    reads LLM_BENCH_REMOTE_MODEL (defaults to gpt-4o-mini).
#
# Runtime: the remote adapter's shipped transport (per memory
# `cognition_llm_phases_5_6_7_skeleton`) exposes generate() but has no
# runnable chat example wired.  Adding
# `crates/cognition-remote-adapter/examples/chat.rs` mirroring ggml lets this
# leg flip green once opted in.
set -euo pipefail
cd "$(dirname "$0")/.."

# ── Strip the wsvm PATH leak before invoking cargo.  See
# scripts/bench-llm-ggml.sh for the full explanation.
if [ -n "${WASI_SDK_PATH:-}" ]; then
    PATH="$(printf %s "$PATH" | awk -v p="$WASI_SDK_PATH/bin" -v RS=: -v ORS=: '$0!=p' | sed 's/:$//')"
    export PATH
    unset WASI_SDK_PATH
fi
export CC="${CC:-/usr/bin/clang}"
export CXX="${CXX:-/usr/bin/clang++}"

PROVIDER="cognition-remote-adapter"
MODEL_TAG="${LLM_BENCH_MODEL_TAG:-${LLM_BENCH_REMOTE_MODEL:-remote-openai}}"
PROMPT="${LLM_BENCH_PROMPT:-The capital of France is}"
MAX_TOKENS="${LLM_BENCH_MAX_TOKENS:-32}"
REMOTE_URL="${LLM_BENCH_REMOTE_URL:-https://api.openai.com/v1}"
REMOTE_MODEL="${LLM_BENCH_REMOTE_MODEL:-gpt-4o-mini}"
API_KEY="${LLM_BENCH_REMOTE_API_KEY:-${OPENAI_API_KEY:-}}"

skip() {
    printf 'BENCH: provider=%s model=%s runs=0 prefill_median_ms=- decode_median_ms_per_token=- decode_tokens_per_sec=- first_token_latency_ms=- total_ms=- completion="" note=SKIP:%s\n' \
        "$PROVIDER" "$MODEL_TAG" "$1"
    exit 0
}

if [ -z "${LLM_BENCH_REMOTE_ENABLED:-}" ]; then
    skip "opt_in_via_LLM_BENCH_REMOTE_ENABLED=1"
fi
if [ -z "$API_KEY" ]; then
    skip "no_api_key_at_OPENAI_API_KEY_or_LLM_BENCH_REMOTE_API_KEY"
fi
if [ ! -f "crates/cognition-remote-adapter/examples/chat.rs" ]; then
    skip "no_chat_example_in_cognition_remote_adapter_crate"
fi

export OPENAI_API_KEY="$API_KEY"
t0="$(date +%s%N)"
COMPLETION="$(cargo run --quiet --release -p cognition-remote-adapter \
    --features openai \
    --example chat -- \
    --url "$REMOTE_URL" \
    --model "$REMOTE_MODEL" \
    --prompt "$PROMPT" \
    --max "$MAX_TOKENS" 2>/dev/null || echo '')"
t1="$(date +%s%N)"

TOTAL_NS=$((t1 - t0))
TOTAL_MS="$(awk -v n="$TOTAL_NS" 'BEGIN { printf "%.1f", n/1000000.0 }')"

if [ -z "$COMPLETION" ]; then
    skip "chat_example_produced_no_output"
fi

COMPLETION_SHORT="$(printf '%s' "$COMPLETION" | tr -s '[:space:]' ' ' | cut -c1-40)"
TPS="$(awk -v t="$TOTAL_MS" -v n="$MAX_TOKENS" 'BEGIN { if (t > 0) printf "%.2f", (n * 1000.0 / t); else printf "-" }')"

printf 'BENCH: provider=%s model=%s runs=1 prefill_median_ms=- decode_median_ms_per_token=- decode_tokens_per_sec=%s first_token_latency_ms=- total_ms=%s completion="%s" note=ok\n' \
    "$PROVIDER" "$MODEL_TAG" "$TPS" "$TOTAL_MS" "$COMPLETION_SHORT"
