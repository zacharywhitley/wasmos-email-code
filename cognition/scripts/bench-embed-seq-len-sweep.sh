#!/usr/bin/env bash
# Cross-lane embed A/B at fixed 128-token length.
#
# NOTE: this was originally scoped as a seq-len sweep, but the current
# model artifacts (both model.onnx and model.tflite) are fixed [1, 128]
# — variable-length inference requires either onnx re-export with
# dynamic axes (blocked on optimum-cli defaults) or torch.export
# recipes. See docs/wasi-nn-embed-lane.md § "Cross-lane fixed-shape
# state" for the current constraint.
#
# So this script runs the honest triple at 128 tokens and dumps
# provider / cold / warm-median / warm-min / first_token_sum for
# whichever lanes are live. Uses the pre-tokenized /tmp/e5-fixture-128
# fixture (auto-generated if missing).
#
# ## Usage
#
#   scripts/bench-embed-seq-len-sweep.sh                  # all lanes @ 128
#   scripts/bench-embed-seq-len-sweep.sh --lanes=ort,litert-xnnpack

set -euo pipefail
cd "$(dirname "$0")/.."

LANES="ort,litert,litert-xnnpack"
for arg in "$@"; do
  case "$arg" in
    --lanes=*)   LANES="${arg#*=}" ;;
    -h|--help)   grep -E '^#' "$0" | sed 's/^# //' | head -20; exit 0 ;;
    *) echo "unknown arg: $arg" >&2; exit 2 ;;
  esac
done

RUNS="${INFLECT_BENCH_RUNS:-10}"
export INFLECT_BENCH_RUNS="$RUNS"

MODEL_DIR="${E5_SMALL_V2_ROOT:-$HOME/git/cognition-models/e5-small-v2}"
FIXTURE_DIR="${EMBED_FIXTURE_DIR:-/tmp/e5-fixture-128}"

if [ ! -f "$FIXTURE_DIR/input_ids.bin" ]; then
    python3 scripts/tokenize-e5-small.py --pad-to=128 \
        "query: what is the capital of France" \
        "$MODEL_DIR" "$FIXTURE_DIR" >&2 || {
            echo "SKIP: tokenizer failed" >&2; exit 0;
        }
fi
export EMBED_FIXTURE_DIR="$FIXTURE_DIR"

echo "=== Cross-lane embed A/B @ 128 tokens (runs=$RUNS) ==="
printf "%-30s %14s %14s %14s %14s\n" "provider" "inf_med_ms" "inf_min_ms" "cold_ms" "first_token_sum"
echo "----------------------------------------------------------------------------------------"

run_one() {
    local provider="$1" script="$2"
    local logf; logf="$(mktemp -t bench-abc.XXXX)"
    if ! bash "$script" >"$logf" 2>&1; then
        printf "%-30s %14s\n" "$provider" "SKIP"
        rm -f "$logf"; return
    fi
    local bench_line; bench_line="$(grep -m1 '^BENCH:' "$logf" || true)"
    rm -f "$logf"
    [ -n "$bench_line" ] || { printf "%-30s %14s\n" "$provider" "SKIP"; return; }
    local infm  ; infm=$(echo   "$bench_line" | grep -oE 'inference_median_ms=[^ ]+' | cut -d= -f2)
    local infmn ; infmn=$(echo  "$bench_line" | grep -oE 'inference_min_ms=[^ ]+'    | cut -d= -f2)
    local cold  ; cold=$(echo   "$bench_line" | grep -oE 'cold_inference_ms=[^ ]+'   | cut -d= -f2)
    local fts   ; fts=$(echo    "$bench_line" | grep -oE 'argmax_value=[^ ]+'        | cut -d= -f2)
    printf "%-30s %14s %14s %14s %14s\n" "$provider" "$infm" "$infmn" "$cold" "$fts"
}

IFS=',' read -ra LANE_ARR <<< "$LANES"
for lane in "${LANE_ARR[@]}"; do
    case "$lane" in
        ort)             run_one "embed-ort-native"            "scripts/bench-native-wasi-nn-embed-ort.sh" ;;
        litert)          run_one "embed-litert-native"         "scripts/bench-native-wasi-nn-embed-litert.sh" ;;
        litert-xnnpack)  run_one "embed-litert-native-xnnpack" "scripts/bench-native-wasi-nn-embed-litert-xnnpack.sh" ;;
        *) echo "unknown lane: $lane" >&2 ;;
    esac
done
