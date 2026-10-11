#!/usr/bin/env bash
# ExecuTorch adopt-mode WebGPU smoke aggregator — runs the identity
# fixture through peer's smoke.component.wasm via the wasmos-browser
# runtime-guest + cognition's WebGpuHost. Not MobileNetV2 (peer's
# ExecuTorch WebGPU delegate doesn't handle MobileNet ops yet), but
# proves the ExecuTorch adopt-mode pipeline is alive end-to-end.
#
# Unblocks the DORMANT flag that was set when the wasi-p2-filesystem-cm
# positional-read gap made even the identity smoke hang. That gap has
# been resolved (V2 primitives added fs-pread + fs-pwrite at slots
# 5-6, per web/src/runtime/gliner-common.js's PRIMITIVES_NUM_FUNCS = 21
# comment).
#
# ## What this benches
#
# smoke-executorch.runtime.wasm (5.3 MB, produced by peer's
# scripts/build-wasi-dawn-shim + cognition's compose recipe) loads
# webgpu_smoke.pte and runs a fixed identity op that returns
# `[21, 64, 129, 216]`. Total elapsed measures: runtime-guest boot +
# composed instantiation + browser:webgpu wire dispatch + one
# ExecuTorch inference + output extraction.
#
# ## Usage
#
#   scripts/bench-runtime-executorch-webgpu-smoke.sh              # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-runtime-executorch-webgpu-smoke.sh
#
# Each iteration is a fresh Node process — matches the
# bench-litert-js.sh discipline.
#
# ## Prereqs (script SKIPs if any absent)
#
#   - Node 22+ for JSPI (Node 24+ default)
#   - web/public/runtime/smoke-executorch.runtime.wasm — produced by
#     bash scripts/compose-executorch-webgpu-smoke.sh (peer's build
#     must have run first — see peer's docs)
#   - web/public/executorch/webgpu_smoke.pte
#   - web/public/runtime/wasmcm_runtime_guest.wasm
#
# ## Note on MobileNetV2 coverage
#
# ExecuTorch's WebGPU delegate op coverage is a work in progress at
# the peer repo — mobilenet_v2.pte is only supported on the XNNPACK
# lane (CPU) today. Adding a MobileNetV2 adopt-mode ExecuTorch row
# requires either (a) peer's WebGPU delegate to grow op coverage or
# (b) a new adopt-mode compose recipe for the XNNPACK lane. Both
# are follow-up work.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

DRIVER="$ROOT/web/test/executorch-adopt-webgpu.headless.mjs"
COMPOSED="$ROOT/web/public/runtime/smoke-executorch.runtime.wasm"
RUNTIME_GUEST="$ROOT/web/public/runtime/wasmcm_runtime_guest.wasm"
FIXTURE="$ROOT/web/public/executorch/webgpu_smoke.pte"

skip() { echo "SKIP executorch-adopt-webgpu: $1" >&2; exit 0; }

[ -f "$DRIVER" ]         || skip "driver missing: $DRIVER"
[ -f "$COMPOSED" ]       || skip "composed .wasm missing: $COMPOSED (run scripts/compose-executorch-webgpu-smoke.sh)"
[ -f "$RUNTIME_GUEST" ]  || skip "runtime-guest missing: $RUNTIME_GUEST"
[ -f "$FIXTURE" ]        || skip "fixture missing: $FIXTURE"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  skip "node $NODE_MAJOR too old for JSPI (need Node 22 with --experimental-wasm-jspi, or Node 24+)"
fi
NODE_ARGS=()
[ "$NODE_MAJOR" -lt 24 ] && NODE_ARGS+=(--experimental-wasm-jspi)

echo "=== ExecuTorch adopt-webgpu identity smoke ($RUNS runs) ===" >&2
echo "    driver:   $DRIVER" >&2
echo "    composed: $COMPOSED" >&2
echo "    fixture:  $FIXTURE (identity — expected output=[21, 64, 129, 216])" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-executorch-adopt.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  ITER_OUT="$(mktemp -t "bench-executorch-adopt.iter.XXXXXX")"
  if ! node "${NODE_ARGS[@]}" "$DRIVER" > "$ITER_OUT" 2>&1; then
    echo "bench-runtime-executorch-webgpu-smoke: iteration $i failed:" >&2
    tail -30 "$ITER_OUT" >&2
    exit 1
  fi
  # Driver emits "HEADLESS: SMOKE PASS output=[21, 64, 129, 216] elapsed_ms=<f>".
  LINE="$(grep -m1 '^HEADLESS: SMOKE PASS' "$ITER_OUT" || true)"
  if [ -z "$LINE" ]; then
    echo "bench-runtime-executorch-webgpu-smoke: iteration $i produced no PASS line" >&2
    tail -20 "$ITER_OUT" >&2
    rm -f "$ITER_OUT"
    exit 1
  fi
  ELAPSED="$(printf '%s' "$LINE" | grep -oE 'elapsed_ms=[0-9.]+' | cut -d= -f2)"
  echo "  run $i/$RUNS: elapsed_ms=$ELAPSED" >&2
  echo "$ELAPSED" >> "$RUN_LOG"
  rm -f "$ITER_OUT"
done

awk -v runs="$RUNS" '
  { arr[NR] = $1 + 0 }
  END {
    for (i = 1; i <= NR; i++) for (j = i + 1; j <= NR; j++) if (arr[j] < arr[i]) { t = arr[i]; arr[i] = arr[j]; arr[j] = t }
    if (NR % 2 == 1) med = arr[(NR + 1) / 2]; else med = (arr[NR / 2] + arr[NR / 2 + 1]) / 2
    printf "BENCH: provider=executorch-adopt-webgpu model=identity_smoke runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f argmax=- argmax_value=- samples=4\n", runs, med, arr[1], med, arr[1]
  }
' "$RUN_LOG"

rm -f "$RUN_LOG"
