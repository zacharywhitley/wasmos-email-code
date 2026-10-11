#!/usr/bin/env bash
# Per-adapter bench: cognition-ort-llm-adapter.
#
# Fixture: LLM_BENCH_ORT_MODEL points at an ONNX file that
# HuggingFace's `optimum-cli export onnx` produces, or a
# transformers-exported .onnx.  For --features ort-rt this MUST be
# a real ONNX graph the ORT session can commit; the NoopBackend
# (default) accepts any file for API-shape validation.
#
# Runtime: mirrors the ggml sibling's shape.  The ort-llm adapter's
# real-ORT lane lives behind `--features ort-rt`; set
# LLM_BENCH_ORT_BACKEND=real (default: real when possible) to route
# through `OrtRtBackend`, or =noop to force the API-only path.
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

PROVIDER="cognition-ort-llm-adapter"
MODEL_TAG="${LLM_BENCH_MODEL_TAG:-ort-generic}"
PROMPT="${LLM_BENCH_PROMPT:-The capital of France is}"
MAX_TOKENS="${LLM_BENCH_MAX_TOKENS:-32}"
ORT_MODEL="${LLM_BENCH_ORT_MODEL:-}"
ORT_BACKEND="${LLM_BENCH_ORT_BACKEND:-real}"
ORT_CONVENTION="${LLM_BENCH_ORT_CONVENTION:-relay}"
ORT_TOKENIZER="${LLM_BENCH_ORT_TOKENIZER:-}"
ORT_EOS="${LLM_BENCH_ORT_EOS:-}"
ORT_NUM_LAYERS="${LLM_BENCH_ORT_NUM_LAYERS:-}"
ORT_NUM_KV_HEADS="${LLM_BENCH_ORT_NUM_KV_HEADS:-}"
ORT_HEAD_DIM="${LLM_BENCH_ORT_HEAD_DIM:-}"

skip() {
    printf 'BENCH: provider=%s model=%s runs=0 prefill_median_ms=- decode_median_ms_per_token=- decode_tokens_per_sec=- first_token_latency_ms=- total_ms=- completion="" note=SKIP:%s\n' \
        "$PROVIDER" "$MODEL_TAG" "$1"
    exit 0
}

if [ -z "$ORT_MODEL" ] || [ ! -e "$ORT_MODEL" ]; then
    skip "no_model_at_LLM_BENCH_ORT_MODEL"
fi

if [ ! -f "crates/cognition-ort-llm-adapter/examples/chat.rs" ]; then
    skip "no_chat_example_in_cognition_ort_llm_adapter_crate"
fi

CARGO_FEATURE_ARGS=()
CHAT_BACKEND_ARGS=()
case "$ORT_BACKEND" in
    real|ort-rt)
        CARGO_FEATURE_ARGS+=(--features ort-rt)
        CHAT_BACKEND_ARGS+=(--backend ort-rt --convention "$ORT_CONVENTION")
        [ -n "$ORT_TOKENIZER" ] && CHAT_BACKEND_ARGS+=(--tokenizer "$ORT_TOKENIZER")
        [ -n "$ORT_EOS" ] && CHAT_BACKEND_ARGS+=(--eos-token "$ORT_EOS")
        [ -n "$ORT_NUM_LAYERS" ] && CHAT_BACKEND_ARGS+=(--num-layers "$ORT_NUM_LAYERS")
        [ -n "$ORT_NUM_KV_HEADS" ] && CHAT_BACKEND_ARGS+=(--num-kv-heads "$ORT_NUM_KV_HEADS")
        [ -n "$ORT_HEAD_DIM" ] && CHAT_BACKEND_ARGS+=(--head-dim "$ORT_HEAD_DIM")
        ;;
    noop)
        CHAT_BACKEND_ARGS+=(--backend noop)
        ;;
    *)
        skip "unknown_LLM_BENCH_ORT_BACKEND=$ORT_BACKEND"
        ;;
esac

t0="$(date +%s%N)"
COMPLETION="$(cargo run --quiet --release -p cognition-ort-llm-adapter \
    "${CARGO_FEATURE_ARGS[@]}" \
    --example chat -- \
    --model "$ORT_MODEL" \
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
