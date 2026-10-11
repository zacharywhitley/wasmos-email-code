#!/usr/bin/env bash
# M17 perf — MobileNetV2 through the M17 producer-side ORT-wasm
# component under cognition's Node + JSPI + wasmos-browser +
# WebGpuHost stack (jco DEPRECATED per M19.9).
#
# Companion to `scripts/bench-tvm-webgpu.sh` and the M18 standalone
# harness at `~/git/onnxruntime-wasm/scripts/bench-mobilenetv2-m18.sh`
# (which drives the SAME ORT-wasm component through wasmtime + wgpu
# native — measured 252.7ms inference median at authoring). This
# script measures the Node+JSPI-side of the same workload so the
# perf-doc row lands with the actual cross-provider Node+JSPI delta.
#
# ## What this measures
#
# Two spans per iteration:
#   * `inference_ms` — JS-observed wall around `session.run(feeds)`
#     inside `web/test/bench-runtime-ort-wasm.mjs`. Comparable to the
#     M18 standalone bench's `INFERENCE_MS` figure with the caveat
#     that this timing spans the wasmos-browser JSPI boundary +
#     browser:webgpu shim dispatch (both non-trivial on this stack).
#   * `wall_ms` — full JS-observed wall from `import(...)` of
#     @tegmentum/onnxruntime-wasm-js through `session.run` return.
#     Includes runtime-guest boot, wgpu-native adapter+device
#     request, component parse+instantiate, model load.
#
# Same one-shot-per-subprocess discipline as bench-tvm-webgpu.sh:
# each iteration is its own `node` subprocess; the aggregator
# medians them into a `BENCH:` line.
#
# ## Usage
#
#   scripts/bench-ort-wasm-mobilenetv2-node.sh                # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-ort-wasm-mobilenetv2-node.sh
#
# ## Prerequisites (script SKIPs if any absent)
#
#   - Node 22+ for JSPI (Node 26 default has JSPI native).
#   - `~/git/onnxruntime-wasm/js/dist/index.js` — built JS parity
#     package (`cd ~/git/onnxruntime-wasm/js && npm install && npm run build`).
#   - `~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
#     — the producer-side ORT-wasm component (`bash link.sh --with-ep`).
#   - `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.ort` +
#     `mobilenetv2_sample.bin` — from
#     `tests/fixtures/gen_mobilenetv2.py`.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BENCH_DRIVER="$ROOT/web/test/bench-runtime-ort-wasm.mjs"
ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
ORT_WASM_JS_DIST="$ORT_WASM_ROOT/js/dist/index.js"
FIXTURES_DIR="$ORT_WASM_ROOT/tests/fixtures"

skip() {
  echo "SKIP bench-ort-wasm-mobilenetv2-node: $1" >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$ORT_WASM_JS_DIST" ] || skip "@tegmentum/onnxruntime-wasm-js dist missing: $ORT_WASM_JS_DIST (cd $ORT_WASM_ROOT/js && npm install && npm run build)"
[ -f "$FIXTURES_DIR/mobilenetv2.ort" ] || skip "MobileNetV2 model missing: $FIXTURES_DIR/mobilenetv2.ort (python tests/fixtures/gen_mobilenetv2.py)"
[ -f "$FIXTURES_DIR/mobilenetv2_sample.bin" ] || skip "MobileNetV2 input missing: $FIXTURES_DIR/mobilenetv2_sample.bin"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  skip "node $NODE_MAJOR is too old for JSPI; need Node 22+ (Node 26 default)"
fi
NODE_FLAGS=()
if [ "$NODE_MAJOR" -lt 26 ]; then
  NODE_FLAGS+=(--experimental-wasm-jspi)
fi

# Warm-vs-cold discipline. Previously spawned $RUNS subprocesses,
# each with a fresh wgpu-native device — cold + warm conflated in
# every iteration. Now spawns ONE subprocess with INFLECT_INNER_RUNS
# and lets the driver loop the inference internally. The first RUN:
# line tagged `warm=0` is the cold iteration (device init + session
# compile dominate); subsequent RUN: lines tagged `warm=1` are the
# steady-state ORT-wasm-node inference measurements. The BENCH: line
# reports both — `inference_*_ms` is the warm median, `cold_inference_ms`
# stays visible separately.
#
# PRIOR NOTE (2026-08 slow state): warm inference was 30+ seconds
# under the historical slow-ORT state — INNER_RUNS_MAX=3 was chosen to
# cap subprocess wall at ~2 minutes. That slow state has not
# reproduced since 2026-08-24 (see `docs/ort-webgpu-perf-disparity-
# 2026-08.md` — the disparity investigation is closed; today's warm-
# inference is ~700ms). Cap raised to 6 (1 cold + 5 warm) so the warm
# median is a stable 5-sample median instead of a fragile 2-sample
# one. Still bounded above so a slow-state relapse doesn't hang the
# aggregator for tens of minutes.
#
# ## Root cause of the historical 32-sec warm cost (2026-08-23)
#
# It's NOT a physical limit — it's a partial migration in
# `~/git/onnxruntime-wasm/`. The upstream project already has a
# `WebGpuContext::GetOrCreateComputePipeline()` cache
# (webgpu_bridge.h:210-286, "Milestone 18 Phase 3 warm-run reclaim")
# that keys on WGSL + entry_point + BGL signature and reuses the
# pipeline+BGL across Compute() calls. Header comment quantifies the
# bug being solved: "MobileNetV2's 25 kernels compile from scratch
# every warm iteration."
#
# BUT only ONE kernel (add_kernel.cc) has been migrated. Every other
# EP kernel — conv, batchnorm, clip, concat, cast, cum_sum, expand,
# gather, depth_to_space, matmul, ... — still uses the old
# CreateShaderModule + CreateComputePipeline pair per Compute(),
# recompiling WGSL from scratch on every warm inference.
#
# MobileNetV2 is dominated by conv + batchnorm + clip(=relu6) — the
# exact kernels that haven't migrated. Fix pattern (per-kernel):
# replace the 4-call CreateShaderModule/CreateBindGroupLayout/
# CreatePipelineLayout/CreateComputePipeline chain with one
# GetOrCreateComputePipeline call — see add_kernel.cc:188 for the
# reference migration.
#
# Estimated warm inference AFTER full migration: comparable to the
# ORT-wasm standalone bench (`~/git/onnxruntime-wasm/scripts/
# bench-mobilenetv2-m18.sh`, ~250ms per its own history). Estimated
# effort: ~1 day of upstream-side per-kernel find/replace + rebuild
# of onnxruntime-wasi.component.wasm.
INNER_RUNS_MAX=6
INNER_RUNS=$((RUNS + 1))
if [ "$INNER_RUNS" -gt "$INNER_RUNS_MAX" ]; then
  INNER_RUNS=$INNER_RUNS_MAX
fi
WARM_RUNS=$((INNER_RUNS - 1))

echo "=== M17 ORT-wasm MobileNetV2 through Node+JSPI (1 cold + $WARM_RUNS warm, wasmos-browser) ===" >&2
echo "    driver:      $BENCH_DRIVER" >&2
echo "    js dist:     $ORT_WASM_JS_DIST" >&2
echo "    fixtures:    $FIXTURES_DIR" >&2
echo "    inner runs:  $INNER_RUNS (1 cold + $WARM_RUNS warm, one subprocess)" >&2
if [ "$RUNS" -gt "$WARM_RUNS" ]; then
  echo "    NOTE:        INFLECT_BENCH_RUNS=$RUNS capped to $WARM_RUNS warm iterations." >&2
  echo "                 See header — per-warm-inference wall is ~30s on this stack;" >&2
  echo "                 higher iteration counts would starve the cross-runtime aggregator." >&2
fi
echo >&2

RUN_LOG="$(mktemp -t "bench-ort-wasm-node.log.XXXXXX")"
ITER_STDOUT="$(mktemp -t "bench-ort-wasm-node.stdout.XXXXXX")"
ITER_STDERR="$(mktemp -t "bench-ort-wasm-node.stderr.XXXXXX")"

if ! INFLECT_INNER_RUNS="$INNER_RUNS" node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" \
       > "$ITER_STDOUT" 2> "$ITER_STDERR"; then
  echo "bench-ort-wasm-node: driver failed:" >&2
  tail -30 "$ITER_STDERR" >&2
  exit 1
fi

# Collect every RUN: line the driver emitted. First is cold; rest warm.
grep -a '^RUN:' "$ITER_STDOUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "bench-ort-wasm-node: driver produced no RUN: lines" >&2
  tail -20 "$ITER_STDOUT" >&2
  exit 1
fi

# Echo each RUN: to stderr so users see per-iter progress in aggregator context.
i=0
while IFS= read -r line; do
  i=$((i + 1))
  echo "  run $i/$INNER_RUNS: $line" >&2
done < "$RUN_LOG"

rm -f "$ITER_STDOUT" "$ITER_STDERR"

BENCH_LINE="$(awk -v runs="$WARM_RUNS" '
  /^RUN:/ {
    warm = 0
    for (i = 2; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")        curInf = v + 0
      else if (k == "wall_ms")        curWall = v + 0
      else if (k == "warm")           warm = v + 0
      else if (k == "argmax")         argmaxSeen[v] = 1
      else if (k == "argmax_value")   argmaxValueSeen[v] = 1
      else if (k == "samples")        samples = v
    }
    if (warm == 0) {
      # Cold-first iteration — kept separately in cold_*_ms fields.
      coldInf = curInf
      coldWall = curWall
    } else {
      warmInf[++nWarm] = curInf
      warmWall[++mWarm] = curWall
    }
  }
  END {
    for (i = 1; i <= nWarm; i++) for (j = i + 1; j <= nWarm; j++) if (warmInf[j] < warmInf[i]) { t = warmInf[i]; warmInf[i] = warmInf[j]; warmInf[j] = t }
    for (i = 1; i <= mWarm; i++) for (j = i + 1; j <= mWarm; j++) if (warmWall[j] < warmWall[i]) { t = warmWall[i]; warmWall[i] = warmWall[j]; warmWall[j] = t }
    if (nWarm % 2 == 1) infMed = warmInf[(nWarm+1)/2]; else infMed = (warmInf[nWarm/2] + warmInf[nWarm/2+1]) / 2.0
    if (mWarm % 2 == 1) wallMed = warmWall[(mWarm+1)/2]; else wallMed = (warmWall[mWarm/2] + warmWall[mWarm/2+1]) / 2.0
    infMin = (nWarm > 0) ? warmInf[1] : 0
    wallMin = (mWarm > 0) ? warmWall[1] : 0
    argmaxes = ""
    for (a in argmaxSeen) { if (argmaxes == "") argmaxes = a; else argmaxes = argmaxes "/" a }
    argmaxValues = ""
    for (v in argmaxValueSeen) { if (argmaxValues == "") argmaxValues = v; else argmaxValues = argmaxValues "/" v }
    printf "BENCH: provider=ort-wasm-mobilenetv2-node-jspi model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, coldInf, coldWall, argmaxes, argmaxValues, samples
  }
' "$RUN_LOG")"

parse_field() {
  echo "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || echo "-"
}

echo >&2
echo "=== Summary ===" >&2
printf '%-40s %13s %13s %13s %13s %13s %13s %8s %14s\n' \
  "Provider" "inf_med(warm)" "inf_min(warm)" "wall_med(warm)" "wall_min(warm)" "cold_inf_ms" "cold_wall_ms" "argmax" "argmax_value"
echo "-----------------------------------------------------------------------------------------------------------------------------------"
printf '%-40s %13s %13s %13s %13s %13s %13s %8s %14s\n' \
  "ort-wasm-mobilenetv2-node-jspi" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" cold_inference_ms) ms" \
  "$(parse_field "$BENCH_LINE" cold_wall_ms) ms" \
  "$(parse_field "$BENCH_LINE" argmax)" \
  "$(parse_field "$BENCH_LINE" argmax_value)"

echo
echo "$BENCH_LINE"

rm -f "$RUN_LOG"
