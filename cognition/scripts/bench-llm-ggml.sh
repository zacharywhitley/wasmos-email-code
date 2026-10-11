#!/usr/bin/env bash
# Per-adapter bench: cognition-ggml-adapter (llama.cpp path).
#
# Runs one generate() through the `chat` example — hardcoded prompt +
# max-tokens count so timings across snapshots stay comparable.
# Parses stderr for the acceptance markers the chat example emits +
# stdout for the generated tokens.  Emits one BENCH: line the top-
# level `scripts/bench-llm-all-runtimes.sh` aggregates.
#
# Fixture: needs a real GGUF at $LLM_BENCH_GGUF (env-var).  When
# unset — or when the path doesn't resolve — emits SKIP with a
# clear reason.  A tiny Q4_K_M is enough for scaffolding smoke;
# fixture acquisition is out of scope for this script.

set -euo pipefail
cd "$(dirname "$0")/.."

# ── Strip the wsvm PATH leak before invoking cargo.
# wsvm prepends $WASI_SDK_PATH/bin to PATH so `clang` resolves to
# the wasi-sdk toolchain — which has no macOS clang runtime, so a
# native cargo build of `llama-cpp-sys-2` fails at link with
# `ld: library 'clang_rt.osx' not found`.  This bench is a
# native run, not a wasm one: drop the wasi-sdk bin from PATH and
# pin CC/CXX to the system compiler for the duration of the
# script.  Callers who already source `wsvm off` don't need this,
# but a fresh shell in the tegmentum environment always does.
if [ -n "${WASI_SDK_PATH:-}" ]; then
    PATH="$(printf %s "$PATH" | awk -v p="$WASI_SDK_PATH/bin" -v RS=: -v ORS=: '$0!=p' | sed 's/:$//')"
    export PATH
    unset WASI_SDK_PATH
fi
export CC="${CC:-/usr/bin/clang}"
export CXX="${CXX:-/usr/bin/clang++}"

PROVIDER="cognition-ggml-adapter"
MODEL_TAG="${LLM_BENCH_MODEL_TAG:-gguf-generic}"
PROMPT="${LLM_BENCH_PROMPT:-The capital of France is}"
MAX_TOKENS="${LLM_BENCH_MAX_TOKENS:-32}"
GGUF_PATH="${LLM_BENCH_GGUF:-}"

skip() {
    printf 'BENCH: provider=%s model=%s runs=0 prefill_median_ms=- decode_median_ms_per_token=- decode_tokens_per_sec=- first_token_latency_ms=- total_ms=- completion="" note=SKIP:%s\n' \
        "$PROVIDER" "$MODEL_TAG" "$1"
    exit 0
}

if [ -z "$GGUF_PATH" ] || [ ! -f "$GGUF_PATH" ]; then
    skip "no_gguf_at_LLM_BENCH_GGUF"
fi

# One-shot: `chat` example prints token pieces to stdout and the
# eng/model info to stderr.  We time it end-to-end here and rely
# on the example's UTF-8 stream for completion capture; the
# example does NOT emit per-phase timings yet — a follow-on
# would add a --print-metrics flag.  For the scaffolding pass,
# total_ms is what we record; prefill / decode splits stay `-`.

t0="$(date +%s%N)"
COMPLETION="$(cargo run --quiet --release -p cognition-ggml-adapter \
    --features llama-cpp \
    --example chat -- \
    --model "$GGUF_PATH" \
    --prompt "$PROMPT" \
    --max "$MAX_TOKENS" \
    --no-echo-prompt 2>/dev/null || echo '')"
t1="$(date +%s%N)"

TOTAL_NS=$((t1 - t0))
TOTAL_MS="$(awk -v n="$TOTAL_NS" 'BEGIN { printf "%.1f", n/1000000.0 }')"

if [ -z "$COMPLETION" ]; then
    skip "chat_example_produced_no_output"
fi

# Trim newlines + collapse whitespace, then take the first 40 chars.
COMPLETION_SHORT="$(printf '%s' "$COMPLETION" | tr -s '[:space:]' ' ' | cut -c1-40)"

# We ran ONE full generate — no split of prefill/decode yet.  Emit
# total_ms + decode_tokens_per_sec approximation (max_tokens/total).
TPS="$(awk -v t="$TOTAL_MS" -v n="$MAX_TOKENS" 'BEGIN { if (t > 0) printf "%.2f", (n * 1000.0 / t); else printf "-" }')"

printf 'BENCH: provider=%s model=%s runs=1 prefill_median_ms=- decode_median_ms_per_token=- decode_tokens_per_sec=%s first_token_latency_ms=- total_ms=%s completion="%s" note=ok\n' \
    "$PROVIDER" "$MODEL_TAG" "$TPS" "$TOTAL_MS" "$COMPLETION_SHORT"
