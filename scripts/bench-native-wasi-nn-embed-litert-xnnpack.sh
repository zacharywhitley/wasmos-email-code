#!/usr/bin/env bash
# Bench harness for the wasi-nn-embed-litert NATIVE lane with
# LITERT_DELEGATE=xnnpack forced. Sibling of
# bench-native-wasi-nn-embed-litert.sh (CPU-baseline TFL kernels)
# — same compose, XNNPACK delegate wired via env var. Landed
# 2026-08-29 after measured 7.5x speedup vs the CPU-baseline row.
#
# Requires a pre-tokenized fixture directory at
# $EMBED_FIXTURE_DIR (default /tmp/e5-fixture) with input_ids.bin +
# attention_mask.bin + token_type_ids.bin. Regenerate via:
#   python3 scripts/tokenize-e5-small.py "<text>" \
#       ~/git/cognition-models/e5-small-v2 $EMBED_FIXTURE_DIR

set -euo pipefail
cd "$(dirname "$0")/.."

RUNS="${INFLECT_BENCH_RUNS:-10}"
for arg in "$@"; do
    case "$arg" in
        --runs=*) RUNS="${arg#*=}" ;;
        *) echo "unknown arg: $arg" >&2; exit 2 ;;
    esac
done

# Env auto-discovery — shared with image-classify (both benches use
# the same wasi-nn-native-host binary).
if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    for _cand in "$HOME/git/executorch"/pip-out/temp.macosx-*/cmake-out; do
        [ -f "$_cand/libexecutorch.a" ] || continue
        EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$_cand"; export EXECUTORCH_RS_EXECUTORCH_LIB_DIR; break
    done
fi
[ -n "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ] || { echo "SKIP: EXECUTORCH_RS_EXECUTORCH_LIB_DIR required" >&2; exit 0; }

if [ -z "${LITERT_LIB_DIR:-}" ]; then
    for _cand in "$HOME/git/LiteRT/cmake_build_c_api"; do
        [ -f "$_cand/libtensorflowlite_c.dylib" ] || continue
        LITERT_LIB_DIR="$_cand"; export LITERT_LIB_DIR; break
    done
fi
[ -n "${LITERT_LIB_DIR:-}" ] || { echo "SKIP: LITERT_LIB_DIR required (shared host binary dep)" >&2; exit 0; }

MODEL_DIR="${E5_SMALL_V2_ROOT:-$HOME/git/cognition-models/e5-small-v2}"
[ -f "$MODEL_DIR/model.tflite" ] || { echo "SKIP: $MODEL_DIR/model.tflite missing (run scripts/export-e5-small-v2-tflite.sh)" >&2; exit 0; }

FIXTURE_DIR="${EMBED_FIXTURE_DIR:-/tmp/e5-fixture-litert}"
if [ ! -f "$FIXTURE_DIR/input_ids.bin" ]; then
    echo "==> generating padded fixture at $FIXTURE_DIR (default text, pad-to=128)" >&2
    python3 scripts/tokenize-e5-small.py \
        --pad-to=128 \
        "query: what is the capital of France" \
        "$MODEL_DIR" \
        "$FIXTURE_DIR" >&2 || {
            echo "SKIP: tokenizer failed (pip install tokenizers?)" >&2
            exit 0
        }
fi

echo "==> bash scripts/compose-wasi-nn-embed-litert-native.sh (same compose, xnnpack via env)" >&2
bash scripts/compose-wasi-nn-embed-litert-native.sh >&2
COMPOSED_OVERRIDE="target/wasm32-wasip1/release/wasi-nn-embed-litert-native-composed.wasm"

echo "==> scripts/native-build.sh build --release -p wasi-nn-native-host" >&2
NATIVE_BUILD_QUIET=1 ./scripts/native-build.sh build --release -p wasi-nn-native-host >&2

HOST_BIN="$(pwd)/target/release/wasi-nn-native-host"
[ -x "$HOST_BIN" ] || { echo "host binary missing: $HOST_BIN" >&2; exit 1; }
export DYLD_LIBRARY_PATH="$LITERT_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"

COMPOSED="$COMPOSED_OVERRIDE"
INNER_RUNS=$((RUNS + 1))

echo "--- single subprocess (--inner-runs $INNER_RUNS) ---" >&2
inner_stdout="$(mktemp -t bench-embed-litert-xnnpack.stdout.XXXX)"
inner_stderr="$(mktemp -t bench-embed-litert-xnnpack.stderr.XXXX)"

if ! "$HOST_BIN" \
        --component "$COMPOSED" \
        --dir "$FIXTURE_DIR:/fixtures" \
        --dir "$MODEL_DIR:/models" \
        --image /fixtures \
        --model "/models/model.tflite?encoding=tflite" \
        --runs 1 \
        --env INFLECT_INNER_RUNS="$INNER_RUNS" \
        --env LITERT_DELEGATE=xnnpack \
        > "$inner_stdout" 2>"$inner_stderr"; then
    echo "subprocess failed" >&2
    tail -60 "$inner_stderr" >&2
    rm -f "$inner_stdout" "$inner_stderr"
    exit 1
fi

LOG="$(mktemp -t bench-embed-litert-xnnpack.log.XXXX)"
run_count=0
while IFS= read -r line; do
    case "$line" in
        *"[guest stdout] RUN: iter="*)
            trimmed="${line##*\[guest stdout\] }"
            iter_field="$(echo "$trimmed" | grep -oE 'iter=[0-9]+' | head -1 | cut -d= -f2)"
            [ -n "$iter_field" ] || continue
            echo "  $trimmed" >&2
            echo "ITER=$iter_field $trimmed" >> "$LOG"
            run_count=$((run_count + 1))
            ;;
    esac
done < "$inner_stderr"
rm -f "$inner_stdout" "$inner_stderr"

[ "$run_count" -eq "$INNER_RUNS" ] || { echo "expected $INNER_RUNS RUN: lines, got $run_count" >&2; rm -f "$LOG"; exit 1; }

HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
bench_line="$(awk -v runs="$RUNS" -v harness_sha="$HARNESS_SHA" \
    -v model_tag="e5-small-v2" -v provider="wasi-nn-embed-litert-xnnpack-native" '
  /^ITER=[0-9]+ RUN:/ {
    curInf = 0; warm = 0
    for (i = 3; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")       curInf = v + 0
      else if (k == "warm")           warm = v + 0
      else if (k == "seq_len")        argmax = v
      else if (k == "first_token_sum") argmax_value = v
      else if (k == "samples")        samples = v
    }
    if (warm == 0) coldInf = curInf
    else warmArr[++nWarm] = curInf
  }
  END {
    for (i = 1; i <= nWarm; i++) for (j = i + 1; j <= nWarm; j++) if (warmArr[j] < warmArr[i]) { t = warmArr[i]; warmArr[i] = warmArr[j]; warmArr[j] = t }
    if (nWarm > 0) {
      if (nWarm % 2 == 1) infMed = warmArr[(nWarm+1)/2]; else infMed = (warmArr[nWarm/2] + warmArr[nWarm/2+1]) / 2.0
      infMin = warmArr[1]
    }
    printf "BENCH: provider=%s model=%s runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s harness_sha=%s\n", \
      provider, model_tag, runs, infMed, infMin, infMed, infMin, coldInf, coldInf, argmax, argmax_value, samples, harness_sha
  }
' "$LOG")"

echo
echo "=== Summary ==="
printf "Provider                                     inference_med   inference_min   seq_len   first_token_sum\n"
echo "-----------------------------------------------------------------------------------------------"
echo "$bench_line" | awk '{
  for (i=1;i<=NF;i++) { split($i,kv,"="); if (kv[1]=="provider") p=kv[2]; if (kv[1]=="inference_median_ms") im=kv[2]; if (kv[1]=="inference_min_ms") ii=kv[2]; if (kv[1]=="argmax") ar=kv[2]; if (kv[1]=="argmax_value") arv=kv[2] }
  printf "%-42s %10.2f ms  %10.2f ms  %6s   %15s\n", p, im, ii, ar, arv
}'
echo
echo "$bench_line"
rm -f "$LOG"
