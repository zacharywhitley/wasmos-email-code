#!/usr/bin/env bash
# ExecuTorch XNNPACK MobileNetV2 adopt-mode bench — CPU-only lane.
# Emits BENCH: line matching the cross-runtime aggregator shape.
#
# ## What this measures
#
# Peer's smoke-wasi-sdk-xnnpack build running MobileNetV2 through
# ExecuTorch's XNNPACK backend, composed with wasi-rs shim stack +
# terminal-null-shim + wasmcm-transpile so the wasmos-browser
# runtime-guest can drive it. Each iteration is a fresh Node
# subprocess.
#
# Uses the SAME .pte fixture the executorch native bench uses (fixed
# deterministic ramp input → argmax=904).
#
# ## Usage
#
#   scripts/bench-runtime-executorch-xnnpack.sh              # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-runtime-executorch-xnnpack.sh
#
# ## Prereqs (SKIPs if any absent)
#
#   * web/public/runtime/xnnpack-executorch.runtime.wasm — produced by
#     bash scripts/compose-executorch-xnnpack-smoke.sh
#   * web/public/executorch/mobilenet_v2_xnnpack.pte
#   * Node 22+ (JSPI)

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
INNER_RUNS=$((RUNS + 1))   # 1 cold + $RUNS warm, matches TVM/executorch-webgpu adopt pattern

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

DRIVER="$ROOT/web/test/executorch-runtime-xnnpack.headless.mjs"
COMPOSED="$ROOT/web/public/runtime/xnnpack-executorch.runtime.wasm"
RUNTIME_GUEST="$ROOT/web/public/runtime/wasmcm_runtime_guest.wasm"
FIXTURE="$ROOT/web/public/executorch/mobilenet_v2_xnnpack.pte"

skip() { echo "SKIP executorch-runtime-xnnpack: $1" >&2; exit 0; }

[ -f "$DRIVER" ]         || skip "driver missing: $DRIVER"
[ -f "$COMPOSED" ]       || skip "composed .wasm missing: $COMPOSED (run scripts/compose-executorch-xnnpack-smoke.sh)"
[ -f "$RUNTIME_GUEST" ]  || skip "runtime-guest missing: $RUNTIME_GUEST"
[ -f "$FIXTURE" ]        || skip "fixture missing: $FIXTURE"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
[ "$NODE_MAJOR" -ge 22 ] || skip "node $NODE_MAJOR too old for JSPI (need 22+)"
NODE_ARGS=()
[ "$NODE_MAJOR" -lt 24 ] && NODE_ARGS+=(--experimental-wasm-jspi)

echo "=== ExecuTorch XNNPACK MobileNetV2 adopt-mode (1 cold + $RUNS warm, one subprocess) ===" >&2
echo "    driver:      $DRIVER" >&2
echo "    composed:    $COMPOSED (6.7 MB)" >&2
echo "    fixture:     $FIXTURE (peer's mobilenet_v2.pte)" >&2
echo "    inner runs:  $INNER_RUNS (1 cold + $RUNS warm)" >&2
echo >&2

# 1-subprocess-N-inner-runs pattern (mirror of bench-runtime-executorch-
# mobilenet-webgpu.sh from commit 88d2770). Guest reads INFLECT_INNER_
# RUNS via getenv, loops forward() N times, emits RUN: line per iter
# with warm=0 (cold) / warm=1 (warm) tag.
RUN_LOG="$(mktemp -t "bench-xnnpack-adopt.log.XXXXXX")"
ITER_OUT="$(mktemp -t "bench-xnnpack-adopt.iter.XXXXXX")"

if ! INFLECT_INNER_RUNS="$INNER_RUNS" node "${NODE_ARGS[@]}" "$DRIVER" > "$ITER_OUT" 2>&1; then
  echo "bench-runtime-executorch-xnnpack: driver failed:" >&2
  tail -30 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 1
fi

grep '^RUN:' "$ITER_OUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "bench-runtime-executorch-xnnpack: driver produced no RUN: lines" >&2
  tail -20 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 1
fi

i=0
while IFS= read -r line; do
  i=$((i + 1))
  echo "  run $i/$INNER_RUNS: $line" >&2
done < "$RUN_LOG"

rm -f "$ITER_OUT"

# awk aggregation mirrors bench-runtime-executorch-mobilenet-webgpu.sh.
# Only inference_ms + warm tag are per-iter — no wall_ms per iter for
# this bench (harness could add it, not critical for the aggregator).
awk -v runs="$RUNS" '
  /^RUN:/ {
    warm = 0
    for (i = 2; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")        curInf = v + 0
      else if (k == "warm")           warm = v + 0
      else if (k == "argmax")         argmaxSeen[v] = 1
      else if (k == "samples")        samples = v
    }
    if (warm == 0) {
      coldInf = curInf
    } else {
      warmInf[++nWarm] = curInf
    }
  }
  END {
    for (i = 1; i <= nWarm; i++) for (j = i + 1; j <= nWarm; j++) if (warmInf[j] < warmInf[i]) { t = warmInf[i]; warmInf[i] = warmInf[j]; warmInf[j] = t }
    if (nWarm % 2 == 1) infMed = warmInf[(nWarm+1)/2]; else infMed = (warmInf[nWarm/2] + warmInf[nWarm/2+1]) / 2.0
    infMin = (nWarm > 0) ? warmInf[1] : 0
    argmaxes = ""
    for (a in argmaxSeen) { if (argmaxes == "") argmaxes = a; else argmaxes = argmaxes "/" a }
    printf "BENCH: provider=executorch-runtime-xnnpack model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f cold_inference_ms=%.1f argmax=%s argmax_value=- samples=%s\n", runs, infMed, infMin, coldInf, argmaxes, samples
  }
' "$RUN_LOG"

rm -f "$RUN_LOG"
