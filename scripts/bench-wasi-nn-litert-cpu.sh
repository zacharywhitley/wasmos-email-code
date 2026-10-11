#!/usr/bin/env bash
# Bench harness for the LiteRT native lane — runs the CPU
# (reference-kernels) leg and optionally the XNNPACK leg back-to-back.
# Emits one `BENCH:` line per leg.
#
# Mirrors scripts/bench-wasi-nn-executorch-cpu.sh's `BENCH:` line
# shape so LiteRT numbers slot into the same aggregation table as
# the ORT / TVM / ExecuTorch lanes.
#
# ── Modes ───────────────────────────────────────────────────────────
#
# * `--mode=native-host` (default) — invokes the wasmtime-host binary
#   at target/release/litert-native-host against the composed
#   wasi-nn-litert-composed.wasm produced by
#   scripts/compose-wasi-nn-litert-cpu.sh. This is the wasm-side
#   bench Phase 4 delivers.
#
# * `--mode=native-rust` — spawns litert-bench-native directly against
#   a `.tflite` fixture. NO wasi:nn, no wac plug — the raw comparison
#   leg for the native parity check documented in
#   docs/litert-wasm-phases/PHASE_2_5B_FINDINGS.md.
#
# ── Leg selection ───────────────────────────────────────────────────
#
# By default runs `cpu` only (reference kernels). Add `--legs=cpu,xnnpack`
# once the LITERT install ships XNNPACK enabled (default in the LiteRT
# CMake target since Phase 3b).
#
# ── Prerequisites ───────────────────────────────────────────────────
#
# 1. LITERT_LIB_DIR must point at a directory containing
#    libtensorflowlite_c.{dylib,so}. Typical:
#      export LITERT_LIB_DIR=$HOME/git/LiteRT/cmake_build_c_api
#    Built via scripts/build-litert-tflite-c.sh.
#
# 2. .tflite fixture on disk. Convention:
#      $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite
#    Sample input as raw fp32 little-endian bytes (1x3x224x224 = 602112 B):
#      $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224_sample.bin
#
# 3. scripts/compose-wasi-nn-litert-cpu.sh has been run once (produces
#    the composed wasm the native-host mode loads).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
WARMUP="${INFLECT_BENCH_WARMUP:-3}"
MODE="native-host"
LEGS="cpu"

for arg in "$@"; do
    case "$arg" in
        --mode=*)   MODE="${arg#*=}" ;;
        --runs=*)   RUNS="${arg#*=}" ;;
        --warmup=*) WARMUP="${arg#*=}" ;;
        --legs=*)   LEGS="${arg#*=}" ;;
        *) echo "unknown arg: $arg (expected --mode=native-host|native-rust, --runs=<N>, --warmup=<N>, --legs=cpu[,xnnpack])" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
FIXTURE_DIR="$COGNITION_MODELS_DIR/mobilenet-v2-litert"
MODEL_TFLITE="mobilenet_v2_1.0_224.tflite"
INPUT_BIN="mobilenet_v2_1.0_224_sample.bin"

if [ -z "${LITERT_LIB_DIR:-}" ]; then
    # Same auto-discovery pattern as native-image-classify-common.sh
    # so the aggregator's flat env still lands us on the canonical
    # peer build without every runner script needing the env pre-set.
    _litert_root="${LITERT_ROOT:-$HOME/git/LiteRT}"
    for _cand in "$_litert_root/cmake_build_c_api"; do
        if [ -f "$_cand/libtensorflowlite_c.dylib" ] || [ -f "$_cand/libtensorflowlite_c.so" ]; then
            LITERT_LIB_DIR="$_cand"
            export LITERT_LIB_DIR
            break
        fi
    done
    unset _litert_root _cand
fi

if [ -z "${LITERT_LIB_DIR:-}" ]; then
    cat >&2 <<'EOF'

bench-wasi-nn-litert-cpu: LITERT_LIB_DIR is not set. Point at a
directory containing libtensorflowlite_c.{dylib,so}. Typical:

    export LITERT_LIB_DIR=$HOME/git/LiteRT/cmake_build_c_api

Build recipe: scripts/build-litert-tflite-c.sh
Findings:    docs/litert-wasm-phases/PHASE_2_5B_FINDINGS.md

EOF
    exit 2
fi

if [ -f "$LITERT_LIB_DIR/libtensorflowlite_c.dylib" ]; then
    export DYLD_LIBRARY_PATH="$LITERT_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
fi

if [ ! -f "$FIXTURE_DIR/$MODEL_TFLITE" ]; then
    echo "bench-wasi-nn-litert-cpu: missing fixture $FIXTURE_DIR/$MODEL_TFLITE" >&2
    exit 2
fi
if [ ! -f "$FIXTURE_DIR/$INPUT_BIN" ]; then
    echo "bench-wasi-nn-litert-cpu: missing input $FIXTURE_DIR/$INPUT_BIN" >&2
    echo "  Generate a deterministic ramp with:" >&2
    echo "    python3 -c \"import struct,sys; sys.stdout.buffer.write(struct.pack('<%df' % (3*224*224), *[0.5 + 0.25 * (j % 4) for j in range(3*224*224)]))\" > $FIXTURE_DIR/$INPUT_BIN" >&2
    exit 2
fi

case "$MODE" in
    native-host)
        # Build the host binary with the litert-runtime-native link
        # against libtensorflowlite_c. `cargo build` reads
        # LITERT_LIB_DIR through litert-runtime-native's build.rs.
        echo "==> scripts/native-build.sh build --release -p litert-native-host (LITERT_LIB_DIR=$LITERT_LIB_DIR)"
        NATIVE_BUILD_QUIET=1 "$ROOT/scripts/native-build.sh" \
            build --release -p litert-native-host

        COMPOSED="target/wasm32-wasip1/release/wasi-nn-litert-composed.wasm"
        if [ ! -f "$COMPOSED" ]; then
            echo "==> composed wasm missing; running scripts/compose-wasi-nn-litert-cpu.sh"
            bash scripts/compose-wasi-nn-litert-cpu.sh
        fi

        for leg in ${LEGS//,/ }; do
            case "$leg" in
                cpu)     DELEGATE="cpu" ;;
                xnnpack) DELEGATE="xnnpack" ;;
                gpu)     DELEGATE="gpu" ;;
                *) echo "unknown leg: $leg (expected cpu|xnnpack|gpu)" >&2; exit 2 ;;
            esac
            # `--delegate` sets the smoke test's wasi:nn
            # ExecutionTarget hint (Cpu / Gpu / Tpu — that is what
            # wasi:nn's coarse enum can express); `LITERT_DELEGATE=<arm>`
            # picks the specific LiteRT Delegate arm on the satisfier
            # side, out-of-band from wasi:nn.  The env-override is the
            # ONLY way to distinguish reference-kernels from XNNPACK
            # (both are CPU-side execution), or webgpu from ml-drift
            # (both are GPU-side), so bench legs that want a specific
            # delegate MUST set it.  Cpu = default when no override is
            # set, so we skip the env for the cpu leg to prove the
            # ExecutionTarget mapping path stays green.
            echo
            echo "==> leg=$leg delegate=$DELEGATE runs=$RUNS warmup=$WARMUP"

            EXTRA_ENV=()
            if [ "$DELEGATE" != "cpu" ]; then
                EXTRA_ENV=(--env "LITERT_DELEGATE=$DELEGATE")
            fi

            # Warmup passes discarded.
            for _ in $(seq 1 "$WARMUP"); do
                target/release/litert-native-host \
                    --component "$COMPOSED" \
                    --dir "$FIXTURE_DIR:/models" \
                    --model "/models/$MODEL_TFLITE" \
                    --input "/models/$INPUT_BIN" \
                    --delegate "$DELEGATE" \
                    "${EXTRA_ENV[@]}" \
                    --runs 1 >/dev/null 2>&1 || true
            done

            # Timed runs. Aggregate INFERENCE_MS across iterations.
            RUN_LINES=$(mktemp)
            trap 'rm -f "$RUN_LINES"' EXIT
            target/release/litert-native-host \
                --component "$COMPOSED" \
                --dir "$FIXTURE_DIR:/models" \
                --model "/models/$MODEL_TFLITE" \
                --input "/models/$INPUT_BIN" \
                --delegate "$DELEGATE" \
                "${EXTRA_ENV[@]}" \
                --runs "$RUNS" 2>/dev/null | grep '^RUN:' > "$RUN_LINES" || true

            if [ ! -s "$RUN_LINES" ]; then
                echo "  leg=$leg produced no RUN: lines — check LITERT_LIB_DIR and fixture" >&2
                continue
            fi

            # Compute median inference_ms + samples + argmax from the RUN: block.
            awk -v leg="$leg" -v delegate="$DELEGATE" -v runs="$RUNS" -v warmup="$WARMUP" '
                /^RUN:/ {
                    for (i = 1; i <= NF; i++) {
                        split($i, kv, "=");
                        if (kv[1] == "inference_ms") ms[++n] = kv[2] + 0.0;
                        else if (kv[1] == "samples")   samples = kv[2];
                        else if (kv[1] == "argmax")    argmax  = kv[2];
                        else if (kv[1] == "argmax_value") argmax_value = kv[2];
                    }
                }
                END {
                    if (n == 0) exit;
                    # sort ms[]
                    for (i = 1; i <= n; i++) for (j = i+1; j <= n; j++) if (ms[i] > ms[j]) { t = ms[i]; ms[i] = ms[j]; ms[j] = t; }
                    median = (n % 2) ? ms[(n+1)/2] : (ms[n/2] + ms[n/2+1]) / 2;
                    min = ms[1]; max = ms[n];
                    p95_idx = int(0.95 * n + 0.5); if (p95_idx < 1) p95_idx = 1; if (p95_idx > n) p95_idx = n;
                    printf("BENCH: provider=litert-wasm leg=%s delegate=%s warmup=%s runs=%s inference_median_ms=%.2f inference_min_ms=%.2f inference_max_ms=%.2f inference_p95_ms=%.2f samples=%s argmax=%s argmax_value=%s\n",
                        leg, delegate, warmup, runs, median, min, max, ms[p95_idx], samples, argmax, argmax_value);
                }
            ' "$RUN_LINES"
        done
        ;;

    native-rust)
        LITERT_BENCH_NATIVE="target/release/litert-bench-native"
        if [ ! -x "$LITERT_BENCH_NATIVE" ]; then
            echo "==> scripts/native-build.sh build --release -p litert-bench-native (LITERT_LIB_DIR=$LITERT_LIB_DIR)"
            NATIVE_BUILD_QUIET=1 "$ROOT/scripts/native-build.sh" \
                build --release -p litert-bench-native
        fi

        "$LITERT_BENCH_NATIVE" \
            --model "$FIXTURE_DIR/$MODEL_TFLITE" \
            --legs "$LEGS" \
            --runs "$RUNS" \
            --warmup "$WARMUP"
        ;;

    *)
        echo "unknown mode: $MODE (expected native-host or native-rust)" >&2
        exit 2
        ;;
esac
