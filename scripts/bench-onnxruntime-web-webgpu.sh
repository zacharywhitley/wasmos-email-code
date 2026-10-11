#!/usr/bin/env bash
# onnxruntime-web MobileNetV2 aggregator — WebGPU EP variant.
#
# Sibling of `scripts/bench-onnxruntime-web.sh` (wasm CPU EP) — same
# fixture, same driver shape, but drives Microsoft's official
# `onnxruntime-web` at `executionProviders: ['webgpu']` in Node via
# the `webgpu` npm package's dawn.node backend. Publishes as the
# `ort-web-webgpu` row.
#
# ## Why this row exists
#
# The `ort` row (our fork, `bench-ort-wasm-mobilenetv2-node.sh`) runs
# WebGPU. The `ort-web` row (Microsoft, `bench-onnxruntime-web.sh`)
# runs the wasm CPU EP. Different backends → the ~11× warm-median
# gap between them mixes EP-choice and wrapper/seam overhead. This
# row runs Microsoft's WebGPU EP so the WebGPU-vs-WebGPU JS
# comparison is direct.
#
# ## Discipline
#
# One subprocess with `INFLECT_INNER_RUNS` iterations (same pattern
# as `bench-ort-wasm-mobilenetv2-node.sh`). The first RUN: line is
# cold (WGSL→MSL shader compile + Dawn adapter/device init dominate);
# subsequent RUN: lines tagged `warm=1` are steady-state WebGPU
# inference. The BENCH: line reports warm median + separate
# `cold_inference_ms`.
#
# ## Usage
#
#   scripts/bench-onnxruntime-web-webgpu.sh           # 5 warm runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-onnxruntime-web-webgpu.sh
#
# ## Prerequisites (SKIPs cleanly if any absent)
#
#   * Node 20+.
#   * `web/node_modules/onnxruntime-web` (via `cd web && npm install`).
#   * `web/node_modules/webgpu` (Fyrestar dawn-node backend, also via
#     `npm install`).
#   * Fixtures under `$ORT_WASM_ROOT/tests/fixtures/mobilenetv2.onnx`
#     + `mobilenetv2_sample.bin`.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BENCH_DRIVER="$ROOT/web/test/bench-onnxruntime-web-webgpu.mjs"
ORT_WEB_DIR="$ROOT/web/node_modules/onnxruntime-web"
WEBGPU_DIR="$ROOT/web/node_modules/webgpu"
ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
FIXTURES_DIR="$ORT_WASM_ROOT/tests/fixtures"

skip() {
  echo "SKIP ort-web-webgpu: $1" >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -d "$ORT_WEB_DIR/dist" ] || skip "onnxruntime-web not installed: $ORT_WEB_DIR (cd web && npm install)"
[ -d "$WEBGPU_DIR" ] || skip "webgpu npm package not installed: $WEBGPU_DIR (cd web && npm install)"
[ -f "$FIXTURES_DIR/mobilenetv2.onnx" ] || skip "fixture missing: $FIXTURES_DIR/mobilenetv2.onnx (set ORT_WASM_ROOT)"
[ -f "$FIXTURES_DIR/mobilenetv2_sample.bin" ] || skip "fixture missing: $FIXTURES_DIR/mobilenetv2_sample.bin"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 20 ]; then
  skip "node $NODE_MAJOR too old for onnxruntime-web (engines: >=20)"
fi

# 1 cold + N warm inside one subprocess so Dawn's shader cache stays hot.
INNER_RUNS_MAX=6
INNER_RUNS=$((RUNS + 1))
if [ "$INNER_RUNS" -gt "$INNER_RUNS_MAX" ]; then
  INNER_RUNS=$INNER_RUNS_MAX
fi
WARM_RUNS=$((INNER_RUNS - 1))

echo "=== onnxruntime-web WebGPU EP MobileNetV2 through Node (1 cold + $WARM_RUNS warm, dawn.node) ===" >&2
echo "    driver:      $BENCH_DRIVER" >&2
echo "    ort dist:    $ORT_WEB_DIR/dist" >&2
echo "    webgpu pkg:  $WEBGPU_DIR" >&2
echo "    fixtures:    $FIXTURES_DIR" >&2
echo "    inner runs:  $INNER_RUNS (1 cold + $WARM_RUNS warm, one subprocess)" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-ort-web-webgpu.log.XXXXXX")"
ITER_STDOUT="$(mktemp -t "bench-ort-web-webgpu.stdout.XXXXXX")"
ITER_STDERR="$(mktemp -t "bench-ort-web-webgpu.stderr.XXXXXX")"

if ! INFLECT_INNER_RUNS="$INNER_RUNS" node "$BENCH_DRIVER" \
       > "$ITER_STDOUT" 2> "$ITER_STDERR"; then
  echo "bench-onnxruntime-web-webgpu: driver failed:" >&2
  tail -30 "$ITER_STDERR" >&2
  exit 1
fi

if grep -q '^SKIP ort-web-webgpu:' "$ITER_STDERR"; then
  cat "$ITER_STDERR" >&2
  rm -f "$ITER_STDOUT" "$ITER_STDERR" "$RUN_LOG"
  exit 0
fi

grep -a '^RUN:' "$ITER_STDOUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "bench-onnxruntime-web-webgpu: driver produced no RUN: lines" >&2
  tail -20 "$ITER_STDOUT" >&2
  exit 1
fi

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
    printf "BENCH: provider=ort-web-webgpu-node model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, coldInf, coldWall, argmaxes, argmaxValues, samples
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
  "ort-web-webgpu-node" \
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
