#!/usr/bin/env bash
# Phase 5.3 — wasmtime AOT variant of bench-wasi-nn-litert-static-cpu.sh.
#
# Compiles the Phase-4.5 composed component with `wasmtime compile`
# to a `.cwasm` pre-compiled artifact and runs it under
# `wasmtime run --allow-precompiled`, eliminating the per-invocation
# Cranelift compile step. Emits Phase-4.5-shaped BENCH lines PLUS
# a load-phase wall-clock comparison so the cold-start win is visible.
#
# ── Difference from bench-wasi-nn-litert-static-cpu.sh (Phase 4.5) ──
#
# Phase 4.5 (baseline): every `wasmtime run` invocation feeds the
# composed `.wasm` through wasmtime's compile pipeline. wasmtime 47
# has a persistent module cache at
# `~/Library/Caches/BytecodeAlliance.wasmtime/modules/` (macOS) that
# amortises subsequent runs, but the first invocation after a source
# change (or a fresh cache) pays ~300 ms of Cranelift compile time
# for the 3.5 MB static-linked artifact.
#
# Phase 5.3 (this script): `wasmtime compile <composed.wasm> -o
# <composed.cwasm>` is run once (regenerated on source-mtime change);
# `wasmtime run --allow-precompiled <composed.cwasm>` skips codegen
# entirely, mmapping pre-compiled native code directly.
#
# ── Artifact-format constraints (from `wasmtime compile --help`) ────
#
# * `.cwasm` is tightly coupled to the wasmtime version that produced
#   it (wasmtime 47.0.2 here) and the CPU-feature set of the host
#   that ran the compile. Not a portable artifact. Regenerate whenever
#   wasmtime is upgraded or the source `.wasm` changes.
# * `wasmtime compile` in wasmtime 47 accepts BOTH core wasm modules
#   AND full components — the Phase 4.5 composed artifact is a
#   component, and `wasmtime compile` handles it directly.
# * Output `.cwasm` files are (on aarch64-darwin) ELF-shaped
#   containers around native code + Wasmtime metadata; typically
#   2.0-2.5x the size of the source `.wasm`.
#
# ── Prerequisites ───────────────────────────────────────────────────
#
# 1. Composed artifact must exist (produce via
#    `bash scripts/compose-wasi-nn-litert-static-cpu.sh`).
# 2. Fixture on disk (same as Phase 4.5 bench):
#      $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite
#      $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224_sample.bin
# 3. `wasmtime` on PATH (>= 47.0.0) with `compile` and
#    `run --allow-precompiled` support.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
WARMUP="${INFLECT_BENCH_WARMUP:-3}"
LOAD_RUNS="${INFLECT_BENCH_LOAD_RUNS:-10}"

for arg in "$@"; do
    case "$arg" in
        --runs=*)      RUNS="${arg#*=}" ;;
        --warmup=*)    WARMUP="${arg#*=}" ;;
        --load-runs=*) LOAD_RUNS="${arg#*=}" ;;
        --help|-h)
            sed -n '1,60p' "$0"
            exit 0
            ;;
        *) echo "unknown arg: $arg (expected --runs=<N>, --warmup=<N>, --load-runs=<N>)" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
FIXTURE_DIR="$COGNITION_MODELS_DIR/mobilenet-v2-litert"
MODEL_TFLITE="mobilenet_v2_1.0_224.tflite"
INPUT_BIN="mobilenet_v2_1.0_224_sample.bin"
COMPOSED="target/wasm32-wasip1/release/wasi-nn-litert-static-composed.wasm"
COMPOSED_CWASM="target/wasm32-wasip1/release/wasi-nn-litert-static-composed.cwasm"

if [ ! -f "$COMPOSED" ]; then
    echo "==> composed wasm missing; running scripts/compose-wasi-nn-litert-static-cpu.sh"
    bash scripts/compose-wasi-nn-litert-static-cpu.sh
fi
if [ ! -f "$FIXTURE_DIR/$MODEL_TFLITE" ]; then
    echo "bench-wasi-nn-litert-static-cpu-aot: missing fixture $FIXTURE_DIR/$MODEL_TFLITE" >&2
    exit 2
fi
if [ ! -f "$FIXTURE_DIR/$INPUT_BIN" ]; then
    echo "bench-wasi-nn-litert-static-cpu-aot: missing input $FIXTURE_DIR/$INPUT_BIN" >&2
    exit 2
fi
if ! command -v wasmtime >/dev/null 2>&1; then
    echo "bench-wasi-nn-litert-static-cpu-aot: wasmtime not on PATH" >&2
    exit 2
fi

# ── 1. Regenerate .cwasm when source .wasm is newer ─────────────────
regen=0
if [ ! -f "$COMPOSED_CWASM" ]; then
    regen=1
elif [ "$COMPOSED" -nt "$COMPOSED_CWASM" ]; then
    regen=1
fi
if [ "$regen" -eq 1 ]; then
    echo "==> wasmtime compile $COMPOSED -> $COMPOSED_CWASM"
    COMPILE_T=$( { /usr/bin/time -p wasmtime compile "$COMPOSED" -o "$COMPOSED_CWASM" >/dev/null; } 2>&1 | awk '/^real/ {print $2}')
    echo "    compile_wall_s=$COMPILE_T"
else
    echo "==> reusing $COMPOSED_CWASM (source unchanged)"
fi

WASM_SIZE=$(wc -c < "$COMPOSED" | tr -d ' ')
CWASM_SIZE=$(wc -c < "$COMPOSED_CWASM" | tr -d ' ')
echo "==> artifact sizes: wasm=${WASM_SIZE}B cwasm=${CWASM_SIZE}B"

# ── 2. Load-phase wall-clock comparison ──────────────────────────────
#
# Three regimes:
#   (a) cold JIT — wasmtime module cache DISABLED so every run pays
#       full Cranelift compile;
#   (b) warm JIT — default cache (persistent at
#       ~/Library/Caches/BytecodeAlliance.wasmtime/modules/), first
#       run populates cache, subsequent runs mmap it;
#   (c) AOT — pre-compiled .cwasm mmapped directly, no cache path
#       at all.
#
# Reports median wall-clock (real seconds) of $LOAD_RUNS runs per
# regime. Guest-side INFERENCE_MS is emitted per-run too so the
# load-phase overhead is (wall - INFERENCE_MS).
measure_wall() {
    # Runs the given command; discards the child's stdout+stderr and
    # emits ONLY the wall-clock real-seconds value to stdout.
    # `/usr/bin/time -p` writes its own report to fd 2. If we tried
    # `{ /usr/bin/time -p CMD >/dev/null 2>/dev/null; } 2>&1` we would
    # silence time's report too (child's fd 2 and time's fd 2 share
    # the same descriptor). So we wrap the actual command in a
    # `sh -c` sub-invocation that quiets its own descriptors; time
    # still writes to the outer fd 2 which we then redirect to fd 1
    # for the awk pipe.
    { /usr/bin/time -p sh -c '"$@" >/dev/null 2>/dev/null' _ "$@"; } 2>&1 \
        | awk '/^real/ {print $2}'
}
median() {
    printf '%s\n' "$@" | sort -n | awk '
        { a[NR] = $1 }
        END {
            n = NR;
            if (n == 0) { print "nan"; exit }
            if (n % 2) printf "%.3f\n", a[(n+1)/2];
            else printf "%.3f\n", (a[n/2] + a[n/2+1]) / 2;
        }
    '
}

echo
echo "==> load-phase comparison (LOAD_RUNS=$LOAD_RUNS per regime, wall-clock seconds)"

cold_jit_samples=()
for _ in $(seq 1 "$LOAD_RUNS"); do
    t=$(measure_wall wasmtime run -C cache=n \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" cpu)
    cold_jit_samples+=("$t")
done

warm_jit_samples=()
for _ in $(seq 1 "$LOAD_RUNS"); do
    t=$(measure_wall wasmtime run \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" cpu)
    warm_jit_samples+=("$t")
done

aot_samples=()
for _ in $(seq 1 "$LOAD_RUNS"); do
    t=$(measure_wall wasmtime run --allow-precompiled \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED_CWASM" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" cpu)
    aot_samples+=("$t")
done

COLD_JIT_MED=$(median "${cold_jit_samples[@]}")
WARM_JIT_MED=$(median "${warm_jit_samples[@]}")
AOT_MED=$(median "${aot_samples[@]}")

echo "    cold_jit_wall_s_median=$COLD_JIT_MED  samples=(${cold_jit_samples[*]})"
echo "    warm_jit_wall_s_median=$WARM_JIT_MED  samples=(${warm_jit_samples[*]})"
echo "    aot_wall_s_median=$AOT_MED     samples=(${aot_samples[*]})"

# ── 3. Steady-state per-inference timing (AOT arm) ───────────────────
echo
echo "==> AOT steady-state runs=$RUNS warmup=$WARMUP"

for _ in $(seq 1 "$WARMUP"); do
    wasmtime run --allow-precompiled \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED_CWASM" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" cpu >/dev/null 2>&1 || true
done

RUN_LINES=$(mktemp)
trap 'rm -f "$RUN_LINES"' EXIT

for _ in $(seq 1 "$RUNS"); do
    OUT="$(wasmtime run --allow-precompiled \
        --dir "$FIXTURE_DIR::/models" \
        "$COMPOSED_CWASM" \
        "/models/$MODEL_TFLITE" \
        "/models/$INPUT_BIN" cpu 2>/dev/null || true)"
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
    echo "bench-wasi-nn-litert-static-cpu-aot: no successful runs — check composed artifact and fixture" >&2
    exit 1
fi

# Emit the aggregation line. Bench label:
# `provider=litert-wasm-static leg=cpu-aot` — distinct from Phase 4.5's
# `leg=cpu` so both lines can coexist. Adds `load_cold_jit_ms`,
# `load_warm_jit_ms`, `load_aot_ms` for the cold-start comparison
# (converted from wall seconds to ms).
awk -v runs="$RUNS" -v warmup="$WARMUP" \
    -v cold_jit_s="$COLD_JIT_MED" -v warm_jit_s="$WARM_JIT_MED" -v aot_s="$AOT_MED" \
    -v wasm_size="$WASM_SIZE" -v cwasm_size="$CWASM_SIZE" '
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
        for (i = 1; i <= n; i++)
            for (j = i+1; j <= n; j++)
                if (ms[i] > ms[j]) { t = ms[i]; ms[i] = ms[j]; ms[j] = t; }
        median = (n % 2) ? ms[(n+1)/2] : (ms[n/2] + ms[n/2+1]) / 2;
        min = ms[1]; max = ms[n];
        p95_idx = int(0.95 * n + 0.5);
        if (p95_idx < 1) p95_idx = 1;
        if (p95_idx > n) p95_idx = n;
        printf("BENCH: provider=litert-wasm-static leg=cpu-aot delegate=cpu warmup=%s runs=%s inference_median_ms=%.2f inference_min_ms=%.2f inference_max_ms=%.2f inference_p95_ms=%.2f samples=%s argmax=%s argmax_value=%s load_cold_jit_ms=%.1f load_warm_jit_ms=%.1f load_aot_ms=%.1f wasm_bytes=%s cwasm_bytes=%s\n",
            warmup, runs, median, min, max, ms[p95_idx], samples, argmax, argmax_value,
            cold_jit_s * 1000.0, warm_jit_s * 1000.0, aot_s * 1000.0,
            wasm_size, cwasm_size);
    }
' "$RUN_LINES"
