#!/usr/bin/env bash
# Bench the Phase 4.5 fully-wasm LiteRT lane — runs the composed
# `wasi-nn-litert-static-composed.wasm` under stock `wasmtime run`
# (no bespoke host binary, no native LiteRT library link).
#
# Sibling of `bench-wasi-nn-litert-cpu.sh` (Phase 4 native-host path).
# Emits one `BENCH:` line, format matched to the ORT / TVM /
# ExecuTorch aggregation shape so downstream tables slot it in
# alongside the other legs.
#
# ── Difference from bench-wasi-nn-litert-cpu.sh ─────────────────────
#
# Phase 4 bench: builds `litert-native-host` (wasmtime binary that
# statically links `litert-runtime-native` → `libtensorflowlite_c.dylib`),
# runs the composed artifact through it, greps guest stdout for RUN:
# lines. LITERT_LIB_DIR is required.
#
# Phase 4.5 bench (this script): invokes `wasmtime run` directly on
# the composed wasm; the LiteRT runtime is statically linked INTO
# the composed wasm via `litert-runtime-component`. NO native LiteRT
# dylib is loaded at runtime; LITERT_LIB_DIR is NOT required. The
# composed artifact is portable — any preview-2 host with wasi:cli
# + wasi:filesystem can run it. This is the "wasm inference all the
# way down" success criterion for Phase 4.5.
#
# ── Prerequisites ───────────────────────────────────────────────────
#
# 1. Composed artifact must exist. Produce it via:
#      bash scripts/compose-wasi-nn-litert-static-cpu.sh
#
# 2. Fixture on disk (same as Phase 4 bench):
#      $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite
#      $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224_sample.bin
#
# 3. `wasmtime` on PATH (>= 47.0.0). Only wasi:cli + wasi:filesystem
#    support is required; no wasi:nn adapter.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
WARMUP="${INFLECT_BENCH_WARMUP:-3}"

for arg in "$@"; do
    case "$arg" in
        --runs=*)   RUNS="${arg#*=}" ;;
        --warmup=*) WARMUP="${arg#*=}" ;;
        --help|-h)
            sed -n '1,60p' "$0"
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
COMPOSED="target/wasm32-wasip1/release/wasi-nn-litert-static-composed.wasm"

if [ ! -f "$COMPOSED" ]; then
    echo "==> composed wasm missing; running scripts/compose-wasi-nn-litert-static-cpu.sh"
    bash scripts/compose-wasi-nn-litert-static-cpu.sh
fi
if [ ! -f "$FIXTURE_DIR/$MODEL_TFLITE" ]; then
    echo "bench-wasi-nn-litert-static-cpu: missing fixture $FIXTURE_DIR/$MODEL_TFLITE" >&2
    exit 2
fi
if [ ! -f "$FIXTURE_DIR/$INPUT_BIN" ]; then
    echo "bench-wasi-nn-litert-static-cpu: missing input $FIXTURE_DIR/$INPUT_BIN" >&2
    exit 2
fi
if ! command -v wasmtime >/dev/null 2>&1; then
    echo "bench-wasi-nn-litert-static-cpu: wasmtime not on PATH" >&2
    exit 2
fi

echo
echo "==> leg=cpu delegate=cpu runs=$RUNS warmup=$WARMUP (wasmtime static-composed)"

# Warmup passes discarded — first-run interpreter setup + wasmtime
# module compile dominate.
for _ in $(seq 1 "$WARMUP"); do
    wasmtime run \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" \
        cpu >/dev/null 2>&1 || true
done

# Timed runs. Aggregate INFERENCE_MS across iterations. Each
# `wasmtime run` prints a single `INFERENCE_MS=<n.n>` line to
# stdout followed by SAMPLES/ARGMAX/ARGMAX_VALUE/NOTE lines. We
# concatenate one iteration worth into a `RUN:` line for the awk
# aggregator to consume — same shape the Phase 4 bench emits.
RUN_LINES=$(mktemp)
trap 'rm -f "$RUN_LINES"' EXIT

for _ in $(seq 1 "$RUNS"); do
    OUT="$(wasmtime run \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" \
        cpu 2>/dev/null || true)"
    INF=$(printf '%s\n' "$OUT" | awk -F= '/^INFERENCE_MS=/  {print $2}')
    SAMP=$(printf '%s\n' "$OUT" | awk -F= '/^SAMPLES=/       {print $2}')
    ARG=$(printf '%s\n' "$OUT"  | awk -F= '/^ARGMAX=/        {print $2}')
    ARGV=$(printf '%s\n' "$OUT" | awk -F= '/^ARGMAX_VALUE=/  {print $2}')
    if [ -n "$INF" ] && [ -n "$SAMP" ] && [ -n "$ARG" ] && [ -n "$ARGV" ]; then
        printf 'RUN: inference_ms=%s samples=%s argmax=%s argmax_value=%s\n' \
            "$INF" "$SAMP" "$ARG" "$ARGV" >>"$RUN_LINES"
    fi
done

if [ ! -s "$RUN_LINES" ]; then
    echo "bench-wasi-nn-litert-static-cpu: no successful runs — check composed artifact and fixture" >&2
    exit 1
fi

awk -v runs="$RUNS" -v warmup="$WARMUP" '
    /^RUN:/ {
        for (i = 1; i <= NF; i++) {
            split($i, kv, "=");
            if (kv[1] == "inference_ms")      ms[++n] = kv[2] + 0.0;
            else if (kv[1] == "samples")      samples = kv[2];
            else if (kv[1] == "argmax")       argmax  = kv[2];
            else if (kv[1] == "argmax_value") argmax_value = kv[2];
        }
    }
    END {
        if (n == 0) exit;
        # sort ms[]
        for (i = 1; i <= n; i++)
            for (j = i+1; j <= n; j++)
                if (ms[i] > ms[j]) { t = ms[i]; ms[i] = ms[j]; ms[j] = t; }
        median = (n % 2) ? ms[(n+1)/2] : (ms[n/2] + ms[n/2+1]) / 2;
        min = ms[1]; max = ms[n];
        p95_idx = int(0.95 * n + 0.5);
        if (p95_idx < 1) p95_idx = 1;
        if (p95_idx > n) p95_idx = n;
        # Bench-label discipline: `provider=litert-wasm-static leg=cpu`
        # — distinct from Phase 4 `provider=litert-wasm leg=cpu` so
        # the two lines can coexist in the same aggregation table.
        printf("BENCH: provider=litert-wasm-static leg=cpu delegate=cpu warmup=%s runs=%s inference_median_ms=%.2f inference_min_ms=%.2f inference_max_ms=%.2f inference_p95_ms=%.2f samples=%s argmax=%s argmax_value=%s\n",
            warmup, runs, median, min, max, ms[p95_idx], samples, argmax, argmax_value);
    }
' "$RUN_LINES"
