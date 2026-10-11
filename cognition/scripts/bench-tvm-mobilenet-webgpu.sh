#!/usr/bin/env bash
# TVM MobileNetV2 WebGPU wasm-side loader bench — runs
# mobilenet_webgpu_test.wasm through node:wasi + JSPI + cognition's
# WebGpuHost. Wraps N iterations, aggregates into BENCH: line.
#
# ## What this benches
#
# The full wasm-side TVM WebGPU stack:
#   - MobileNetV2 ONNX compiled through TVM 0.25 Relax → WGSL kernels
#     + wasm32-wasi bytecode (scripts/tvm-compile-mobilenet-webgpu.py)
#   - Wasm-side loader (scripts/tvm-mobilenet-webgpu-loader/build.sh)
#     links the compiled artifact with tvm-rt-wasm's runtime libs
#   - Node driver (web/test/bench-tvm-mobilenet-webgpu.mjs) satisfies
#     browser:webgpu via cognition's shim; wasi:filesystem via node:wasi
#
# Each iteration is one fresh Node subprocess. Full elapsed includes
# WebGPU device init + shader compile — comparable in spirit to the
# executorch-adopt-xnnpack row's "boot + inference" total.
#
# ## Usage
#
#   scripts/bench-tvm-mobilenet-webgpu.sh              # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-tvm-mobilenet-webgpu.sh
#
# ## Prereqs (SKIPs if any absent)
#
#   - Node 22+ for JSPI
#   - scripts/tvm-mobilenet-webgpu-loader/build/mobilenet_webgpu_test.wasm
#     (built via scripts/tvm-mobilenet-webgpu-loader/build.sh)
#   - ~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_sample.bin

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

DRIVER="$ROOT/web/test/bench-tvm-mobilenet-webgpu.mjs"
WASM="$ROOT/scripts/tvm-mobilenet-webgpu-loader/build/mobilenet_webgpu_test.wasm"
FIXTURE="${MOBILENET_FIXTURE_DIR:-$HOME/git/onnxruntime-wasm/tests/fixtures}/mobilenetv2_sample.bin"

skip() { echo "SKIP tvm-mobilenet-webgpu: $1" >&2; exit 0; }

[ -f "$DRIVER" ]  || skip "driver missing: $DRIVER"
[ -f "$WASM" ]    || skip "wasm missing: $WASM (run scripts/tvm-mobilenet-webgpu-loader/build.sh)"
[ -f "$FIXTURE" ] || skip "fixture missing: $FIXTURE"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
[ "$NODE_MAJOR" -ge 22 ] || skip "node $NODE_MAJOR too old for JSPI"
NODE_ARGS=()
[ "$NODE_MAJOR" -lt 24 ] && NODE_ARGS+=(--experimental-wasm-jspi)

echo "=== TVM MobileNetV2 WebGPU wasm-side loader ($RUNS runs) ===" >&2
echo "    wasm: $WASM ($(du -h "$WASM" | cut -f1))" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-tvm-mobilenet-webgpu.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  ITER_OUT="$(mktemp -t "bench-tvm-mobilenet-webgpu.iter.XXXXXX")"
  if ! node "${NODE_ARGS[@]}" "$DRIVER" > "$ITER_OUT" 2>&1; then
    echo "bench-tvm-mobilenet-webgpu: iteration $i failed:" >&2
    tail -20 "$ITER_OUT" >&2
    exit 1
  fi
  # Two lines to parse:
  #   TVM_OUT: argmax=<n> argmax_value=<f> samples=<n>   (from wasm)
  #   RUN: inference_ms=<f> wall_ms=<f> provider=...     (from .mjs)
  RUN_LINE="$(grep -m1 '^RUN:' "$ITER_OUT" || true)"
  TVM_LINE="$(grep -m1 '^TVM_OUT:' "$ITER_OUT" || true)"
  if [ -z "$RUN_LINE" ] || [ -z "$TVM_LINE" ]; then
    echo "bench-tvm-mobilenet-webgpu: iteration $i produced no RUN:/TVM_OUT line" >&2
    tail -20 "$ITER_OUT" >&2
    rm -f "$ITER_OUT"
    exit 1
  fi
  INF="$(printf '%s' "$RUN_LINE" | grep -oE 'inference_ms=[0-9.]+' | cut -d= -f2)"
  WALL="$(printf '%s' "$RUN_LINE" | grep -oE 'wall_ms=[0-9.]+' | cut -d= -f2)"
  ARG="$(printf '%s' "$TVM_LINE" | grep -oE 'argmax=[0-9]+' | cut -d= -f2)"
  ARGV="$(printf '%s' "$TVM_LINE" | grep -oE 'argmax_value=[0-9.-]+' | cut -d= -f2)"
  echo "  run $i/$RUNS: inference_ms=$INF wall_ms=$WALL argmax=$ARG argmax_value=$ARGV" >&2
  printf '%s %s %s %s\n' "$INF" "$WALL" "$ARG" "$ARGV" >> "$RUN_LOG"
  rm -f "$ITER_OUT"
done

awk -v runs="$RUNS" '
  { inf[NR] = $1 + 0; wall[NR] = $2 + 0; ax = $3; axv = $4 }
  END {
    # sort inference times
    for (i = 1; i <= NR; i++) for (j = i + 1; j <= NR; j++) if (inf[j] < inf[i]) { t = inf[i]; inf[i] = inf[j]; inf[j] = t }
    for (i = 1; i <= NR; i++) for (j = i + 1; j <= NR; j++) if (wall[j] < wall[i]) { t = wall[i]; wall[i] = wall[j]; wall[j] = t }
    if (NR % 2 == 1) infMed = inf[(NR + 1) / 2]; else infMed = (inf[NR / 2] + inf[NR / 2 + 1]) / 2
    if (NR % 2 == 1) wallMed = wall[(NR + 1) / 2]; else wallMed = (wall[NR / 2] + wall[NR / 2 + 1]) / 2
    printf "BENCH: provider=tvm-mobilenet-webgpu model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f argmax=%s argmax_value=%s samples=1000\n", runs, infMed, inf[1], wallMed, wall[1], ax, axv
  }
' "$RUN_LOG"

rm -f "$RUN_LOG"
