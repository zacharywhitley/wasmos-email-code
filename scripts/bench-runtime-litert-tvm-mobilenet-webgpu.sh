#!/usr/bin/env bash
# LiteRT-via-TVM MobileNetV2 WebGPU adopt-mode bench — Path A from
# `docs/wasi-nn-litert-webgpu-scoping.md`.  Ingests LiteRT's
# `mobilenet_v2_1.0_224.tflite` through the TFLite→ONNX→TVM Relax→
# WebGPU compile pipeline (`scripts/tvm-compile-litert-mobilenet-
# webgpu.py`) and drives it through the SAME wasmos-browser adopt
# stack the shipped `bench-runtime-tvm-mobilenet-webgpu.sh` uses —
# just with a different composed artifact stem (`tvm-mobilenet-
# webgpu-litert.runtime.wasm`) and LiteRT-derived argmax expectations
# (1001-class head w/ background at 0 → argmax=795).
#
# Numeric result is TVM's (different compiler + WebGPU codegen than
# LiteRT's native GPU delegate would produce).  For a customer whose
# requirement is "run this TFLite in the browser with WebGPU perf,"
# this is transparent — same weights, same normalization at
# preprocessing time, WebGPU-shipped codegen.
#
# ## Prereqs (auto-skip on absence)
#
#   * `scripts/tvm-mobilenet-webgpu-loader/build-litert/mobilenet_
#     webgpu_test.wasm` — built by
#     `TVM_LOADER_VARIANT=litert bash scripts/tvm-mobilenet-webgpu-
#     loader/build.sh` after `scripts/tvm-compile-litert-mobilenet-
#     webgpu.py` staged the litert-derived `.tar` at
#     `~/git/cognition-models/mobilenet-v2-litert-tvm-webgpu/`.
#   * `TVM_LOADER_VARIANT=litert bash scripts/compose-tvm-mobilenet-
#     webgpu-adopt.sh` published the composed adopt artifact to
#     `web/public/runtime/tvm-mobilenet-webgpu-litert.runtime.wasm`.
#   * MobileNetV2 sample fixture (same one the ORT-derived lane uses
#     — the input tensor doesn't change per compile path).
#
# ## Warm-vs-cold discipline
#
# Same as the sibling `bench-runtime-tvm-mobilenet-webgpu.sh` — one
# subprocess, INFLECT_INNER_RUNS iterations INSIDE main() (1 cold +
# N warm), driver emits one `RUN:` line per iter.
#
# See also:
#   * `docs/wasi-nn-litert-webgpu-scoping.md` — Path A rationale.
#   * `~/.claude/…/memory/litert_target.md` — 4-role shape audit of
#     the 10 in-tree LiteRT crates that this bench extends.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
INNER_RUNS=$((RUNS + 1))     # 1 cold + $RUNS warm

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

DRIVER="$ROOT/web/test/tvm-mobilenet-webgpu-runtime.headless.mjs"
COMPOSED="$ROOT/web/public/runtime/tvm-mobilenet-webgpu-litert.runtime.wasm"
RUNTIME_GUEST="$ROOT/web/public/runtime/wasmcm_runtime_guest.wasm"
FIXTURE="${MOBILENET_FIXTURE_DIR:-$HOME/git/onnxruntime-wasm/tests/fixtures}/mobilenetv2_sample.bin"

skip() { echo "SKIP litert-tvm-webgpu-runtime: $1" >&2; exit 0; }

[ -f "$DRIVER" ]         || skip "driver missing: $DRIVER"
[ -f "$COMPOSED" ]       || skip "composed .wasm missing: $COMPOSED (run TVM_LOADER_VARIANT=litert bash scripts/compose-tvm-mobilenet-webgpu-runtime.sh)"
[ -f "$RUNTIME_GUEST" ]  || skip "runtime-guest missing: $RUNTIME_GUEST"
[ -f "$FIXTURE" ]        || skip "fixture missing: $FIXTURE"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
[ "$NODE_MAJOR" -ge 22 ] || skip "node $NODE_MAJOR too old for JSPI"
NODE_ARGS=()
[ "$NODE_MAJOR" -lt 24 ] && NODE_ARGS+=(--experimental-wasm-jspi)

echo "=== LiteRT-via-TVM MobileNetV2 WebGPU adopt-mode (1 cold + $RUNS warm, one subprocess) ===" >&2
echo "    composed:    $COMPOSED ($(du -h "$COMPOSED" | cut -f1))" >&2
echo "    driver:      $DRIVER" >&2
echo "    inner runs:  $INNER_RUNS (1 cold + $RUNS warm)" >&2
echo >&2

ITER_OUT="$(mktemp -t "bench-litert-tvm-webgpu-runtime.iter.XXXXXX")"
RUN_LOG="$(mktemp -t "bench-litert-tvm-webgpu-runtime.log.XXXXXX")"

# Variant seam — reuse the shipped driver but retarget it at the
# litert-derived artifact + argmax.
#
# argmax=819 is the observed byte-parity answer on the shared
# `mobilenetv2_sample.bin` fixture — NOT a "real prediction," and
# NOT the LiteRT-native answer either.  Reason: the shared sample
# is a DETERMINISTIC RAMP (`x = 0.5 + 0.25 * arange`, values from
# 0.5 to 37632.25 across 150528 fp32 elements — see
# ~/git/onnxruntime-wasm/tests/fixtures/gen_mobilenetv2.py), not
# a normalized image tensor.  Every bench row that feeds this
# sample gets a "what does this weight set map this synthetic ramp
# to" answer, not a class prediction; the numeric argmax differs
# between weight sets purely because different weights react
# differently to the same unbounded ramp.
#
# So: 819 for LiteRT-through-TVM on this ramp; 470 for ORT-through-
# TVM (`tvm-mobilenet-webgpu-runtime`); 904 for ExecuTorch on this
# ramp.  None of them are "correct" — all of them are byte-parity
# smoke-test answers that survive across the compile / codegen /
# runtime stack when nothing in that stack drifts.
#
# A real-image fixture that would give a real 795 (LiteRT-native's
# reported class on its trained input space) would need a fresh
# preprocessing pipeline in cognition-models/; that's a distinct
# slice, tracked as follow-up in [[litert_target]].
#
# Value tolerance disabled by default; set
# TVM_ADOPT_EXPECTED_ARGMAX_VALUE=<measured> +
# TVM_ADOPT_ARGMAX_VALUE_TOL=<eps> to enable after baking a value.
if ! INFLECT_INNER_RUNS="$INNER_RUNS" \
     TVM_ADOPT_COMPOSED_NAME="tvm-mobilenet-webgpu-litert.runtime.wasm" \
     TVM_ADOPT_EXPECTED_ARGMAX="${TVM_ADOPT_EXPECTED_ARGMAX:-819}" \
     TVM_ADOPT_EXPECTED_ARGMAX_VALUE="${TVM_ADOPT_EXPECTED_ARGMAX_VALUE:-skip}" \
     node "${NODE_ARGS[@]}" "$DRIVER" > "$ITER_OUT" 2>&1; then
  echo "bench-runtime-litert-tvm-mobilenet-webgpu: driver failed:" >&2
  tail -30 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 1
fi

grep '^RUN:' "$ITER_OUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "bench-runtime-litert-tvm-mobilenet-webgpu: driver produced no RUN: lines" >&2
  tail -30 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 1
fi

i=0
while IFS= read -r line; do
  i=$((i + 1))
  echo "  run $i/$INNER_RUNS: $line" >&2
done < "$RUN_LOG"

# Emit the aggregator-consumable BENCH: line for the top-level
# bench-mobilenetv2-all-runtimes.sh awk block.  Parses same key set
# as the sibling tvm-webgpu-adopt row.  awk here is macOS-baseline
# (no asort); sort the numeric lists in the shell instead.
COLD_INF=""
COLD_WALL=""
WARM_INFS=""
WARM_WALLS=""
LAST_ARGMAX=""
LAST_ARGMAX_VALUE=""
while IFS= read -r line; do
  inf="$(echo "$line" | sed -n 's/.*inference_ms=\([0-9.]*\).*/\1/p')"
  wall="$(echo "$line" | sed -n 's/.*wall_ms=\([0-9.]*\).*/\1/p')"
  warm="$(echo "$line" | sed -n 's/.*warm=\([01]\).*/\1/p')"
  argmax="$(echo "$line" | sed -n 's/.*argmax=\([0-9-]*\).*/\1/p')"
  argmax_value="$(echo "$line" | sed -n 's/.*argmax_value=\([0-9.-]*\).*/\1/p')"
  LAST_ARGMAX="$argmax"
  LAST_ARGMAX_VALUE="$argmax_value"
  if [ "$warm" = "0" ]; then
    COLD_INF="$inf"
    COLD_WALL="$wall"
  else
    WARM_INFS="${WARM_INFS}${inf}
"
    WARM_WALLS="${WARM_WALLS}${wall}
"
  fi
done < "$RUN_LOG"

if [ -z "$WARM_INFS" ]; then
  echo "ERR: no warm iters" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 1
fi

_median() { printf '%s' "$1" | grep -v '^$' | sort -n | awk 'BEGIN{i=0} {a[i++]=$0} END{if(i%2){print a[(i-1)/2]}else{print a[i/2-1]}}'; }
_min()    { printf '%s' "$1" | grep -v '^$' | sort -n | head -1; }

WARM_MIN="$(_min "$WARM_INFS")"
WARM_MED="$(_median "$WARM_INFS")"
WALL_MIN="$(_min "$WARM_WALLS")"
WALL_MED="$(_median "$WARM_WALLS")"

# Keys match sibling `bench-runtime-tvm-mobilenet-webgpu.sh` so the
# top-level bench-mobilenetv2-all-runtimes.sh awk block can parse
# `inference_median_ms` / `inference_min_ms` / `wall_median_ms` /
# `wall_min_ms` — not the local `warm_min` / `warm_median` shorthands.
printf 'BENCH: provider=litert-tvm-webgpu-runtime model=mobilenetv2 runs=%d inference_median_ms=%.2f inference_min_ms=%.2f wall_median_ms=%.2f wall_min_ms=%.2f cold_inference_ms=%.2f cold_wall_ms=%.2f argmax=%s argmax_value=%s samples=- note=WARM_MEDIAN_via_runner_inner_runs\n' \
  "$RUNS" "$WARM_MED" "$WARM_MIN" "$WALL_MED" "$WALL_MIN" "$COLD_INF" "$COLD_WALL" "$LAST_ARGMAX" "$LAST_ARGMAX_VALUE"

rm -f "$ITER_OUT" "$RUN_LOG"
