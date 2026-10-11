#!/usr/bin/env bash
# Cross-engine LLM benchmark aggregator.  Sibling of
# `scripts/bench-mobilenetv2-all-runtimes.sh` but keyed on LLM
# metrics (prefill / decode / total) rather than single-shot
# inference_ms.
#
# Legs (see `scripts/bench-llm-<engine>.sh`):
#
#   ggml     → cognition-ggml-adapter (llama.cpp path).  Runnable
#              when a GGUF is at $LLM_BENCH_GGUF; SKIPs otherwise.
#   tvm      → cognition-tvm-llm-adapter — SCAFFOLD, awaits per-
#              adapter smoke bin analogous to ggml's chat example.
#   ort      → cognition-ort-llm-adapter — SCAFFOLD, same status.
#   remote   → cognition-remote-adapter (OpenAI-compatible).
#              OPT-IN via LLM_BENCH_REMOTE_ENABLED=1; SKIPs by
#              default because real invocation costs tokens.
#
# BENCH: schema each leg emits (all fields required — dashes for
# unmeasured):
#
#   BENCH: provider=<name> model=<tag> runs=<N> \
#          prefill_median_ms=<f|- > \
#          decode_median_ms_per_token=<f|- > \
#          decode_tokens_per_sec=<f|- > \
#          first_token_latency_ms=<f|- > \
#          total_ms=<f|- > \
#          completion="<40-char-snippet>" \
#          note=<ok|SKIP:reason>
#
# Snapshot JSON schema (--json):
#
#   {
#     "runs": <N>,
#     "runtimes": {
#       "<leg>": {
#         "prefill_median_ms":     "<f|- >",
#         "decode_median_ms_per_token": "<f|- >",
#         "decode_tokens_per_sec": "<f|- >",
#         "first_token_latency_ms": "<f|- >",
#         "total_ms":              "<f|- >",
#         "completion":            "<snippet>",
#         "notes":                 "<ok|SKIP:...>"
#       },
#       ...
#     }
#   }
#
# `completion` doubles as the correctness gate — non-empty +
# semantically-plausible signals the engine produced real
# tokens; SKIP legs leave it empty.
#
# Cross-reference: bench-mobilenetv2-all-runtimes.sh handles the
# single-shot inference workloads (image-classify); this script
# handles autoregressive generation workloads (LLM).  They share
# no state.

set -euo pipefail
cd "$(dirname "$0")/.."

# ── Strip the wsvm PATH leak before invoking cargo (via each leg).
# wsvm prepends $WASI_SDK_PATH/bin to PATH so `clang` resolves to
# the wasi-sdk toolchain — which has no macOS clang runtime, so a
# native cargo build of `llama-cpp-sys-2` / `ort-sys` fails at
# link with `ld: library 'clang_rt.osx' not found`.  These
# benches are native, not wasm.  Applied once here so each leg
# inherits the cleaned env; the individual leg scripts also
# apply it defensively when run directly.
if [ -n "${WASI_SDK_PATH:-}" ]; then
    PATH="$(printf %s "$PATH" | awk -v p="$WASI_SDK_PATH/bin" -v RS=: -v ORS=: '$0!=p' | sed 's/:$//')"
    export PATH
    unset WASI_SDK_PATH
fi
export CC="${CC:-/usr/bin/clang}"
export CXX="${CXX:-/usr/bin/clang++}"

OUTPUT_MODE="human"
LEGS_FILTER=""

for arg in "$@"; do
    case "$arg" in
        --json)         OUTPUT_MODE="json" ;;
        --csv)          OUTPUT_MODE="csv" ;;
        --legs=*)       LEGS_FILTER="${arg#*=}" ;;
        -h|--help)
            sed -n '2,60p' "$0"
            exit 0
            ;;
        *) echo "unknown arg: $arg" >&2; exit 2 ;;
    esac
done

LEG_NAMES=(ggml tvm ort remote)
LEG_SCRIPTS=(
    "scripts/bench-llm-ggml.sh"
    "scripts/bench-llm-tvm.sh"
    "scripts/bench-llm-ort.sh"
    "scripts/bench-llm-remote.sh"
)

_leg_selected() {
    local leg="$1"
    [ -z "$LEGS_FILTER" ] && return 0
    case ",$LEGS_FILTER," in
        *,"$leg",*) return 0 ;;
        *) return 1 ;;
    esac
}

# Extract a `key=` field from a BENCH: line.  Handles quoted
# values (`completion="..."`) by preserving the quote-bounded
# payload.  Returns "-" if the key is absent.
parse_field() {
    local line="$1" key="$2"
    case "$line" in
        *"$key=\""*)
            printf '%s' "${line#*$key=\"}" | sed -e 's/".*//'
            ;;
        *"$key="*)
            printf '%s' "${line#*$key=}" | awk '{print $1}'
            ;;
        *)
            printf '%s' "-"
            ;;
    esac
}

# Collect BENCH: line per leg.
LEG_LINES=()
for i in "${!LEG_NAMES[@]}"; do
    name="${LEG_NAMES[$i]}"
    script="${LEG_SCRIPTS[$i]}"
    if ! _leg_selected "$name"; then
        LEG_LINES[$i]=""
        continue
    fi
    echo "=== Running $name via $script ===" >&2
    if line="$(bash "$script" 2>&2 | grep '^BENCH:' | head -1)"; then
        LEG_LINES[$i]="$line"
    else
        LEG_LINES[$i]=""
    fi
done

emit_json_row() {
    local name="$1" line="$2" trailing="$3"
    local prefill decode_pt tps ttft total completion notes
    if [ -z "$line" ]; then
        prefill="-"; decode_pt="-"; tps="-"; ttft="-"; total="-"; completion=""; notes="SKIP:leg_produced_no_output"
    else
        prefill="$(parse_field  "$line" prefill_median_ms)"
        decode_pt="$(parse_field "$line" decode_median_ms_per_token)"
        tps="$(parse_field      "$line" decode_tokens_per_sec)"
        ttft="$(parse_field     "$line" first_token_latency_ms)"
        total="$(parse_field    "$line" total_ms)"
        completion="$(parse_field "$line" completion)"
        notes="$(parse_field    "$line" note)"
    fi
    printf '    "%s": {"prefill_median_ms":"%s","decode_median_ms_per_token":"%s","decode_tokens_per_sec":"%s","first_token_latency_ms":"%s","total_ms":"%s","completion":"%s","notes":"%s"}%s\n' \
        "$name" "$prefill" "$decode_pt" "$tps" "$ttft" "$total" "$completion" "$notes" "$trailing"
}

emit_text_row() {
    local name="$1" line="$2"
    if [ -z "$line" ]; then
        printf '%-10s %10s %10s %10s %10s %10s %-40s %s\n' \
            "$name" "-" "-" "-" "-" "-" "" "SKIP"
        return
    fi
    local prefill decode_pt tps ttft total completion notes
    prefill="$(parse_field    "$line" prefill_median_ms)"
    decode_pt="$(parse_field  "$line" decode_median_ms_per_token)"
    tps="$(parse_field        "$line" decode_tokens_per_sec)"
    ttft="$(parse_field       "$line" first_token_latency_ms)"
    total="$(parse_field      "$line" total_ms)"
    completion="$(parse_field "$line" completion)"
    notes="$(parse_field      "$line" note)"
    printf '%-10s %10s %10s %10s %10s %10s %-40s %s\n' \
        "$name" "$prefill" "$decode_pt" "$tps" "$ttft" "$total" "$completion" "$notes"
}

case "$OUTPUT_MODE" in
    json)
        echo "{"
        echo "  \"runs\": 1,"
        echo "  \"schema\": \"llm-v1\","
        echo "  \"runtimes\": {"
        LAST=$((${#LEG_NAMES[@]} - 1))
        for i in "${!LEG_NAMES[@]}"; do
            trailing=","
            [ "$i" -eq "$LAST" ] && trailing=""
            emit_json_row "${LEG_NAMES[$i]}" "${LEG_LINES[$i]}" "$trailing"
        done
        echo "  }"
        echo "}"
        ;;
    csv|human|*)
        printf '%-10s %10s %10s %10s %10s %10s %-40s %s\n' \
            "leg" "prefill" "dec/tok" "tok/s" "ttft" "total" "completion" "notes"
        printf '%-10s %10s %10s %10s %10s %10s %-40s %s\n' \
            "----------" "----------" "----------" "----------" "----------" "----------" \
            "----------------------------------------" "----"
        for i in "${!LEG_NAMES[@]}"; do
            emit_text_row "${LEG_NAMES[$i]}" "${LEG_LINES[$i]}"
        done
        ;;
esac
