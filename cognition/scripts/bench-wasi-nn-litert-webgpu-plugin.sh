#!/usr/bin/env bash
# Bench the cognition-authored WebGPU delegate leg — the
# downstream-plugin path (Path E.4).  The delegate is a
# static C++ archive built out of
# `crates/litert-webgpu-delegate` and linked into
# `litert-native-host` alongside the native LiteRT dylib.
# `LITERT_DELEGATE=webgpu` selects the arm at session load.
#
# Sibling of `bench-wasi-nn-litert-cpu.sh`.  Differences:
#   1. Builds the delegate archive first
#      (`liblitert_webgpu_delegate.a`).
#   2. Builds `litert-native-host` with the archive on its
#      link line — turns on the
#      `--cfg litert_webgpu_linked` in
#      `litert-runtime-native`, so the `Delegate::Webgpu`
#      arm's extern decls resolve and attach the delegate
#      at session load.
#   3. Passes `LITERT_DELEGATE=webgpu` env into the host so
#      the `wasi-nn-litert-component` satisfier maps the
#      execution target onto `Delegate::Webgpu` (rather than
#      the ExecutionTarget-derived default).
#
# Bench-label discipline: `provider=litert-wasm leg=webgpu-plugin
# delegate=webgpu` — distinct from the ml-drift-blocker stub
# (`bench-wasi-nn-litert-webgpu.sh`, leg=litert-webgpu) so
# both can coexist in aggregation tables until the ml-drift
# path unblocks upstream.
#
# ── Prerequisites ───────────────────────────────────────────────────
#
# 1. `LITERT_LIB_DIR` pointing at a directory containing
#    `libtensorflowlite_c.{dylib,so}`.  Typical:
#      export LITERT_LIB_DIR=$HOME/git/LiteRT/cmake_build_c_api
#
# 2. `LITERT_ROOT` (optional; defaults to `$HOME/git/LiteRT`)
#    for the delegate archive build — must be a LiteRT
#    checkout that publishes `tflite/c/common.h`.
#
# 3. Composed wasm — this script builds it via
#    `compose-wasi-nn-litert-webgpu-plugin.sh` if missing.
#
# 4. .tflite + input fixture on disk (same as the CPU leg).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
WARMUP="${INFLECT_BENCH_WARMUP:-3}"

for arg in "$@"; do
    case "$arg" in
        --runs=*)   RUNS="${arg#*=}" ;;
        --warmup=*) WARMUP="${arg#*=}" ;;
        --help|-h)
            sed -n '1,50p' "$0"
            exit 0
            ;;
        *) echo "unknown arg: $arg (expected --runs=<N>, --warmup=<N>)" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

LITERT_ROOT_DEFAULT="$HOME/git/LiteRT"
LITERT_ROOT="${LITERT_ROOT:-$LITERT_ROOT_DEFAULT}"

if [ -z "${LITERT_LIB_DIR:-}" ]; then
    # Auto-discover on the canonical peer path (mirrors the pattern
    # in scripts/lib/native-image-classify-common.sh and
    # scripts/bench-wasi-nn-litert-cpu.sh) so the aggregator's flat
    # env doesn't need this set explicitly.
    for _cand in "$LITERT_ROOT/cmake_build_c_api"; do
        if [ -f "$_cand/libtensorflowlite_c.dylib" ] || [ -f "$_cand/libtensorflowlite_c.so" ]; then
            LITERT_LIB_DIR="$_cand"
            export LITERT_LIB_DIR
            break
        fi
    done
    unset _cand
fi

if [ -z "${LITERT_LIB_DIR:-}" ]; then
    cat >&2 <<'EOF'

bench-wasi-nn-litert-webgpu-plugin: LITERT_LIB_DIR is not set.
Point at a directory containing libtensorflowlite_c.{dylib,so}:

    export LITERT_LIB_DIR=$HOME/git/LiteRT/cmake_build_c_api

Build recipe: scripts/build-litert-tflite-c.sh

EOF
    exit 2
fi

if [ ! -f "$LITERT_ROOT/tflite/c/common.h" ]; then
    echo "bench-wasi-nn-litert-webgpu-plugin: LITERT_ROOT ($LITERT_ROOT) does not contain tflite/c/common.h" >&2
    exit 2
fi

# DYLD_LIBRARY_PATH-inject the LiteRT lib dir so libtensorflowlite_c.dylib
# resolves at runtime — the native host binary has the dylib as a
# @rpath dep, but the release cargo profile doesn't stamp an rpath.
if [ -f "$LITERT_LIB_DIR/libtensorflowlite_c.dylib" ]; then
    export DYLD_LIBRARY_PATH="$LITERT_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
fi

COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
FIXTURE_DIR="$COGNITION_MODELS_DIR/mobilenet-v2-litert"
MODEL_TFLITE="mobilenet_v2_1.0_224.tflite"
INPUT_BIN="mobilenet_v2_1.0_224_sample.bin"

if [ ! -f "$FIXTURE_DIR/$MODEL_TFLITE" ]; then
    echo "bench-wasi-nn-litert-webgpu-plugin: missing fixture $FIXTURE_DIR/$MODEL_TFLITE" >&2
    exit 2
fi
if [ ! -f "$FIXTURE_DIR/$INPUT_BIN" ]; then
    echo "bench-wasi-nn-litert-webgpu-plugin: missing input $FIXTURE_DIR/$INPUT_BIN" >&2
    exit 2
fi

# ── 1. Build the delegate archive ────────────────────────────────────
# Roadmap §3 Phase E — activate `--features dispatch-runtime` on the
# delegate so `wgpu_bridge::litert_wgpu_*` bodies dispatch through a
# real WebGPU device instead of returning null.  Under the older
# no-feature build the delegate compiles cleanly but every kernel
# Invoke returns kTfLiteError, which LiteRT can't fall back from —
# the WebGPU arm of the model would fail hard.  With the feature on,
# WebGpuKernelInvoke encodes real dispatches through wgpu-rs (Metal
# on macOS, Vulkan on Linux, D3D12 on Windows).
echo "==> scripts/native-build.sh build --release -p litert-webgpu-delegate --features dispatch-runtime"
LITERT_ROOT="$LITERT_ROOT" NATIVE_BUILD_QUIET=1 ./scripts/native-build.sh \
    build --release -p litert-webgpu-delegate --features dispatch-runtime

ARCHIVE=$(find target/release/build/litert-webgpu-delegate-* -name "liblitert_webgpu_delegate.a" 2>/dev/null | head -1)
if [ -z "$ARCHIVE" ]; then
    # `cc` puts the archive under the build script's OUT_DIR — that's
    # named target/release/build/<crate>-<hash>/out/.  Some releases of
    # `cc` land the archive one directory up; look there too.
    ARCHIVE=$(find target/release/build/litert-webgpu-delegate-* -name "liblitert_webgpu_delegate*.a" 2>/dev/null | head -1)
fi
if [ -z "$ARCHIVE" ] || [ ! -f "$ARCHIVE" ]; then
    echo "bench-wasi-nn-litert-webgpu-plugin: liblitert_webgpu_delegate.a missing under target/release/build/. Check litert-webgpu-delegate/build.rs output." >&2
    exit 1
fi
ARCHIVE_DIR="$(dirname "$ARCHIVE")"
echo "    delegate archive: $ARCHIVE"

# ── 2. Build litert-native-host with the delegate archive linked ─────
# `--features webgpu-dispatch` cascades to
# litert-webgpu-delegate/dispatch-runtime so the wgpu Rust FFI
# symbols (litert_wgpu_init, _dispatch, _read_buffer, ...) get
# linked into the final binary alongside the C++ archive.  Without
# the cascade, the archive references those symbols but the crate
# graph never brings in a wgpu-backed implementation → link fails.
echo "==> scripts/native-build.sh build --release -p litert-native-host --features webgpu-dispatch"
LITERT_LIB_DIR="$LITERT_LIB_DIR" \
    LITERT_WEBGPU_DELEGATE_LIB_DIR="$ARCHIVE_DIR" \
    NATIVE_BUILD_QUIET=1 ./scripts/native-build.sh \
    build --release -p litert-native-host --features webgpu-dispatch

NATIVE_HOST="target/release/litert-native-host"
if [ ! -x "$NATIVE_HOST" ]; then
    echo "bench-wasi-nn-litert-webgpu-plugin: $NATIVE_HOST missing after build" >&2
    exit 1
fi

# ── 3. Compose the wasm if missing ───────────────────────────────────
COMPOSED="target/wasm32-wasip1/release/wasi-nn-litert-webgpu-plugin-composed.wasm"
if [ ! -f "$COMPOSED" ]; then
    echo "==> composed wasm missing; running scripts/compose-wasi-nn-litert-webgpu-plugin.sh"
    bash scripts/compose-wasi-nn-litert-webgpu-plugin.sh
fi

# ── 4. Warmup + timed runs ───────────────────────────────────────────
echo
echo "==> leg=webgpu-plugin delegate=webgpu runs=$RUNS warmup=$WARMUP"

for _ in $(seq 1 "$WARMUP"); do
    "$NATIVE_HOST" \
        --component "$COMPOSED" \
        --dir "$FIXTURE_DIR:/models" \
        --model "/models/$MODEL_TFLITE" \
        --input "/models/$INPUT_BIN" \
        --delegate "gpu" \
        --env "LITERT_DELEGATE=webgpu" \
        --runs 1 >/dev/null 2>&1 || true
done

RUN_LINES=$(mktemp)
trap 'rm -f "$RUN_LINES"' EXIT

"$NATIVE_HOST" \
    --component "$COMPOSED" \
    --dir "$FIXTURE_DIR:/models" \
    --model "/models/$MODEL_TFLITE" \
    --input "/models/$INPUT_BIN" \
    --delegate "gpu" \
    --env "LITERT_DELEGATE=webgpu" \
    --runs "$RUNS" 2>&1 | tee >(grep '^BENCH:' >&2) | grep '^RUN:' > "$RUN_LINES" || true

if [ ! -s "$RUN_LINES" ]; then
    echo "bench-wasi-nn-litert-webgpu-plugin: no RUN: lines — check LITERT_LIB_DIR, LITERT_ROOT, and delegate archive linkage" >&2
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
        for (i = 1; i <= n; i++) for (j = i+1; j <= n; j++) if (ms[i] > ms[j]) { t = ms[i]; ms[i] = ms[j]; ms[j] = t; }
        median = (n % 2) ? ms[(n+1)/2] : (ms[n/2] + ms[n/2+1]) / 2;
        min = ms[1]; max = ms[n];
        p95_idx = int(0.95 * n + 0.5); if (p95_idx < 1) p95_idx = 1; if (p95_idx > n) p95_idx = n;
        printf("BENCH: provider=litert-wasm leg=webgpu-plugin delegate=webgpu warmup=%s runs=%s inference_median_ms=%.2f inference_min_ms=%.2f inference_max_ms=%.2f inference_p95_ms=%.2f samples=%s argmax=%s argmax_value=%s\n",
            warmup, runs, median, min, max, ms[p95_idx], samples, argmax, argmax_value);
    }
' "$RUN_LINES"
