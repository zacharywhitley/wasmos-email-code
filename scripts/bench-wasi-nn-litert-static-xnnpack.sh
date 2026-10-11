#!/usr/bin/env bash
# Bench the Phase 5.1 fully-wasm LiteRT XNNPACK lane — runs the composed
# `wasi-nn-litert-static-xnnpack-composed.wasm` under stock `wasmtime run`
# with `LITERT_DELEGATE=xnnpack` env override so the wasi-nn-litert
# satisfier maps to `Delegate::Xnnpack` inside the wasm-static runtime.
#
# Sibling of `bench-wasi-nn-litert-static-cpu.sh` (Phase 4.5 wasm-static
# CPU-reference kernels). Only difference: env var + composed-artifact
# path. Emits BENCH line labeled `provider=litert-wasm-static leg=xnnpack`
# to distinguish from the CPU leg in aggregation tables.
#
# ── Prerequisites ───────────────────────────────────────────────────
#
# 1. Composed artifact must exist. Produce it via:
#      bash scripts/compose-wasi-nn-litert-static-xnnpack.sh
#
# 2. Fixture on disk (same as Phase 4.5 bench):
#      $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite
#      $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224_sample.bin
#
# 3. `wasmtime` on PATH (>= 47.0.0).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
WARMUP="${INFLECT_BENCH_WARMUP:-3}"

for arg in "$@"; do
    case "$arg" in
        --runs=*)   RUNS="${arg#*=}" ;;
        --warmup=*) WARMUP="${arg#*=}" ;;
        --help|-h)
            sed -n '1,40p' "$0"
            exit 0
            ;;
        *) echo "unknown arg: $arg (expected --runs=<N>, --warmup=<N>)" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
FIXTURE_DIR="$COGNITION_MODELS_DIR/mobilenet-v2-litert"
MODEL_TFLITE="mobilenet_v2_1.0_224.tflite"
INPUT_BIN="mobilenet_v2_1.0_224_sample.bin"
COMPOSED="target/wasm32-wasip1/release/wasi-nn-litert-static-xnnpack-composed.wasm"

if [ ! -f "$COMPOSED" ]; then
    echo "==> composed wasm missing; running scripts/compose-wasi-nn-litert-static-xnnpack.sh"
    bash scripts/compose-wasi-nn-litert-static-xnnpack.sh
fi
if [ ! -f "$FIXTURE_DIR/$MODEL_TFLITE" ]; then
    echo "bench-wasi-nn-litert-static-xnnpack: missing fixture $FIXTURE_DIR/$MODEL_TFLITE" >&2
    exit 2
fi
if [ ! -f "$FIXTURE_DIR/$INPUT_BIN" ]; then
    echo "bench-wasi-nn-litert-static-xnnpack: missing input $FIXTURE_DIR/$INPUT_BIN" >&2
    exit 2
fi
if ! command -v wasmtime >/dev/null 2>&1; then
    echo "bench-wasi-nn-litert-static-xnnpack: wasmtime not on PATH" >&2
    exit 2
fi

echo
echo "==> leg=xnnpack delegate=xnnpack runs=$RUNS warmup=$WARMUP (wasmtime static-composed)"

# Warmup passes discarded — first-run interpreter setup + wasmtime
# module compile dominate. LITERT_DELEGATE=xnnpack tells the satisfier
# to override the ExecutionTarget-derived mapping and pass Delegate::Xnnpack
# through to the wasm-static runtime.
for _ in $(seq 1 "$WARMUP"); do
    wasmtime run \
        --env LITERT_DELEGATE=xnnpack \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" \
        cpu >/dev/null 2>&1 || true
done

# Timed runs.
RUN_LINES=$(mktemp)
trap 'rm -f "$RUN_LINES"' EXIT

# Millisecond wall-clock via perl (BSD `date` on macOS lacks %N for
# nanosecond precision; perl Time::HiRes is always installed).
now_ms() { perl -MTime::HiRes -e 'printf "%d", Time::HiRes::time() * 1000'; }

for _ in $(seq 1 "$RUNS"); do
    T0="$(now_ms)"
    OUT="$(wasmtime run \
        --env LITERT_DELEGATE=xnnpack \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" \
        cpu 2>/dev/null || true)"
    T1="$(now_ms)"
    WALL=$((T1 - T0))
    INF=$(printf '%s\n' "$OUT" | awk -F= '/^INFERENCE_MS=/  {print $2}')
    SAMP=$(printf '%s\n' "$OUT" | awk -F= '/^SAMPLES=/       {print $2}')
    ARG=$(printf '%s\n' "$OUT"  | awk -F= '/^ARGMAX=/        {print $2}')
    ARGV=$(printf '%s\n' "$OUT" | awk -F= '/^ARGMAX_VALUE=/  {print $2}')
    if [ -n "$INF" ] && [ -n "$SAMP" ] && [ -n "$ARG" ] && [ -n "$ARGV" ]; then
        # wall_ms here spans the entire `wasmtime run` subprocess —
        # module load + inference + output serialization. Larger than
        # inference_ms by the wasmtime-startup + composed-module-load
        # cost (~50-200 ms cold). The cross-runtime aggregator
        # (bench-mobilenetv2-all-runtimes.sh) plots this next to the
        # ExecuTorch tensor-alloc-to-argmax wall_ms and the ORT
        # session.run wall_ms — cell-comparable in spirit.
        printf 'RUN: inference_ms=%s wall_ms=%s samples=%s argmax=%s argmax_value=%s\n' \
            "$INF" "$WALL" "$SAMP" "$ARG" "$ARGV" >>"$RUN_LINES"
    fi
done

if [ ! -s "$RUN_LINES" ]; then
    echo "bench-wasi-nn-litert-static-xnnpack: no successful runs — check composed artifact and fixture" >&2
    exit 1
fi

awk -v runs="$RUNS" -v warmup="$WARMUP" '
    /^RUN:/ {
        for (i = 1; i <= NF; i++) {
            split($i, kv, "=");
            if (kv[1] == "inference_ms")      { ms[++n] = kv[2] + 0.0; }
            else if (kv[1] == "wall_ms")      { wms[++wn] = kv[2] + 0.0; }
            else if (kv[1] == "samples")      samples = kv[2];
            else if (kv[1] == "argmax")       argmax  = kv[2];
            else if (kv[1] == "argmax_value") argmax_value = kv[2];
        }
    }
    END {
        if (n == 0) exit;
        for (i = 1; i <= n; i++)
            for (j = i+1; j <= n; j++)
                if (ms[i] > ms[j]) { t = ms[i]; ms[i] = ms[j]; ms[j] = t; }
        median = (n % 2) ? ms[(n+1)/2] : (ms[n/2] + ms[n/2+1]) / 2;
        min = ms[1]; max = ms[n];
        p95_idx = int(0.95 * n + 0.5);
        if (p95_idx < 1) p95_idx = 1;
        if (p95_idx > n) p95_idx = n;
        # Same treatment on wall_ms.
        for (i = 1; i <= wn; i++)
            for (j = i+1; j <= wn; j++)
                if (wms[i] > wms[j]) { t = wms[i]; wms[i] = wms[j]; wms[j] = t; }
        wall_median = (wn > 0) ? ((wn % 2) ? wms[(wn+1)/2] : (wms[wn/2] + wms[wn/2+1]) / 2) : 0;
        wall_min = (wn > 0) ? wms[1] : 0;
        wall_max = (wn > 0) ? wms[wn] : 0;
        printf("BENCH: provider=litert-wasm-static leg=xnnpack delegate=xnnpack warmup=%s runs=%s inference_median_ms=%.2f inference_min_ms=%.2f inference_max_ms=%.2f inference_p95_ms=%.2f wall_median_ms=%.2f wall_min_ms=%.2f wall_max_ms=%.2f samples=%s argmax=%s argmax_value=%s\n",
            warmup, runs, median, min, max, ms[p95_idx], wall_median, wall_min, wall_max, samples, argmax, argmax_value);
    }
' "$RUN_LINES"
