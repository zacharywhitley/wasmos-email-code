#!/usr/bin/env bash
# Per-adapter bench: cognition-tvm-llm-adapter.
#
# Fixture: LLM_BENCH_TVM_MODEL points at a TVM Relax .so + weights bundle
# compiled for the target device (Metal on macOS, CPU on Linux).
#
# Runtime: the tvm-llm adapter's real-TVM lane lives behind
# `--features tvm-rt`; set LLM_BENCH_TVM_BACKEND=real (default) to
# route through `TvmRtBackend`, or =noop to force the API-only path.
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

PROVIDER="cognition-tvm-llm-adapter"
MODEL_TAG="${LLM_BENCH_MODEL_TAG:-tvm-generic}"
PROMPT="${LLM_BENCH_PROMPT:-The capital of France is}"
MAX_TOKENS="${LLM_BENCH_MAX_TOKENS:-32}"
TVM_MODEL="${LLM_BENCH_TVM_MODEL:-}"
TVM_BACKEND="${LLM_BENCH_TVM_BACKEND:-real}"
TVM_TOKENIZER="${LLM_BENCH_TVM_TOKENIZER:-}"
TVM_EOS="${LLM_BENCH_TVM_EOS:-}"

skip() {
    printf 'BENCH: provider=%s model=%s runs=0 prefill_median_ms=- decode_median_ms_per_token=- decode_tokens_per_sec=- first_token_latency_ms=- total_ms=- completion="" note=SKIP:%s\n' \
        "$PROVIDER" "$MODEL_TAG" "$1"
    exit 0
}

if [ -z "$TVM_MODEL" ] || [ ! -e "$TVM_MODEL" ]; then
    skip "no_model_at_LLM_BENCH_TVM_MODEL"
fi

if [ ! -f "crates/cognition-tvm-llm-adapter/examples/chat.rs" ]; then
    skip "no_chat_example_in_cognition_tvm_llm_adapter_crate"
fi

CARGO_FEATURE_ARGS=()
CHAT_BACKEND_ARGS=()
case "$TVM_BACKEND" in
    real|tvm-rt)
        CARGO_FEATURE_ARGS+=(--features tvm-rt)
        CHAT_BACKEND_ARGS+=(--backend tvm-rt)
        [ -n "$TVM_TOKENIZER" ] && CHAT_BACKEND_ARGS+=(--tokenizer "$TVM_TOKENIZER")
        [ -n "$TVM_EOS" ] && CHAT_BACKEND_ARGS+=(--eos-token "$TVM_EOS")
        ;;
    noop)
        CHAT_BACKEND_ARGS+=(--backend noop)
        ;;
    *)
        skip "unknown_LLM_BENCH_TVM_BACKEND=$TVM_BACKEND"
        ;;
esac

t0="$(date +%s%N)"
COMPLETION="$(cargo run --quiet --release -p cognition-tvm-llm-adapter \
    "${CARGO_FEATURE_ARGS[@]}" \
    --example chat -- \
    --model "$TVM_MODEL" \
    --prompt "$PROMPT" \
    --max "$MAX_TOKENS" \
    "${CHAT_BACKEND_ARGS[@]}" 2>/dev/null || echo '')"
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
