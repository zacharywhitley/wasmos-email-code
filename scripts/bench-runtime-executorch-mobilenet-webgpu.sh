#!/usr/bin/env bash
# ExecuTorch MobileNetV2 WebGPU adopt-mode aggregator — ExecuTorch's
# VulkanBackend/WebGPU delegate composed via wasi-dawn-shim +
# browser:webgpu@0.8.0 + wasmos-browser adopt-mode. Sibling of
# bench-runtime-tvm-mobilenet-webgpu.sh but with ExecuTorch's runtime
# instead of TVM's Relax VM.
#
# ## Known blocker (2026-08-16, confirmed 2026-08-24)
#
# Live verification currently blocked on wasi-rs's
# `wasi-p2-filesystem-cm` shim gaps AND/OR executorch-webgpu's own
# adopt-mode wire-up. The BufferDataLoader path in the runner (see
# scripts/executorch-mobilenet-webgpu-loader/mobilenet_webgpu_runner.cpp
# file-header rationale block) sidesteps the peer smoke runner's
# (~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/runner.cpp)
# InvalidProgram-at-1200-bytes failure by pre-slurping the .pte via a
# single forward-only stream, but a downstream `unreachable` trap still
# fires inside the wasmcm dispatch layer before the runner emits its
# EXECUTORCH_OUT: line. This bench SKIPs cleanly on that failure so the
# aggregator surfaces a dash row rather than propagating error text.
#
# When the underlying stack unblocks (wasi-rs fs-pread + rebuild, or
# whatever tearing down the current unreachable trap), remove the SKIP
# note and re-run — the runner, compose, driver, bench, and aggregator
# wiring are all in place already.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
INNER_RUNS=$((RUNS + 1))   # 1 cold + $RUNS warm, matches TVM adopt pattern

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

DRIVER="$ROOT/web/test/executorch-mobilenet-webgpu-runtime.headless.mjs"
COMPOSED="$ROOT/web/public/runtime/executorch-mobilenet-webgpu.runtime.wasm"
RUNTIME_GUEST="$ROOT/web/public/runtime/wasmcm_runtime_guest.wasm"
FIXTURE_DIR="${EXECUTORCH_MOBILENET_FIXTURE_DIR:-$HOME/git/cognition-models/mobilenet-v2-executorch}"

skip() { echo "SKIP executorch-mobilenet-webgpu-runtime: $1" >&2; exit 0; }

[ -f "$DRIVER" ]                          || skip "driver missing: $DRIVER"
[ -f "$COMPOSED" ]                        || skip "composed .wasm missing: $COMPOSED (run scripts/compose-executorch-mobilenet-webgpu-runtime.sh)"
[ -f "$RUNTIME_GUEST" ]                   || skip "runtime-guest missing: $RUNTIME_GUEST"
[ -f "$FIXTURE_DIR/mobilenet_v2_webgpu.pte" ]  || skip ".pte missing: $FIXTURE_DIR/mobilenet_v2_webgpu.pte"
[ -f "$FIXTURE_DIR/mobilenet_v2_sample.bin" ]  || skip "input fixture missing: $FIXTURE_DIR/mobilenet_v2_sample.bin"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
[ "$NODE_MAJOR" -ge 22 ] || skip "node $NODE_MAJOR too old for JSPI"
NODE_ARGS=()
[ "$NODE_MAJOR" -lt 24 ] && NODE_ARGS+=(--experimental-wasm-jspi)

echo "=== ExecuTorch MobileNetV2 WebGPU adopt-mode (1 cold + $RUNS warm, one subprocess) ===" >&2
echo "    composed:    $COMPOSED ($(du -h "$COMPOSED" | cut -f1))" >&2
echo "    inner runs:  $INNER_RUNS (1 cold + $RUNS warm)" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-executorch-webgpu-adopt.log.XXXXXX")"
ITER_OUT="$(mktemp -t "bench-executorch-webgpu-adopt.iter.XXXXXX")"

# 1-subprocess-N-inner-runs pattern (mirror of bench-runtime-tvm-mobilenet-
# webgpu.sh from commit d66201d). Guest reads INFLECT_INNER_RUNS via
# std::getenv and loops the forward pass, emitting RUN: line per iter
# with warm=0 (cold) / warm=1 (warm) tag.
if ! INFLECT_INNER_RUNS="$INNER_RUNS" node "${NODE_ARGS[@]}" "$DRIVER" > "$ITER_OUT" 2>&1; then
  echo "SKIP executorch-mobilenet-webgpu-runtime: driver failed (see failure below):" >&2
  tail -20 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 0
fi

# Per-iter RUN: lines from the guest. Prefer these over the legacy
# HEADLESS SMOKE PASS line for aggregation; the HEADLESS line is a
# single-value summary that hides the cold-vs-warm split.
grep '^RUN:' "$ITER_OUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "SKIP executorch-mobilenet-webgpu-runtime: driver produced no RUN: lines" >&2
  tail -20 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 0
fi

i=0
while IFS= read -r line; do
  i=$((i + 1))
  echo "  run $i/$INNER_RUNS: $line" >&2
done < "$RUN_LOG"

rm -f "$ITER_OUT"

# Parse cold (warm=0) + warm (warm=1) — mirror of bench-wasi-nn-tvm-
# mobilenet.sh awk shape so the aggregator's parse_field logic picks
# both up uniformly.
awk -v runs="$RUNS" '
  /^RUN:/ {
    warm = 0
    for (i = 2; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")        curInf = v + 0
      else if (k == "warm")           warm = v + 0
      else if (k == "argmax")         argmaxSeen[v] = 1
      else if (k == "argmax_value")   argmaxValueSeen[v] = 1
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
    argmaxValues = ""
    for (v in argmaxValueSeen) { if (argmaxValues == "") argmaxValues = v; else argmaxValues = argmaxValues "/" v }
    printf "BENCH: provider=executorch-mobilenet-webgpu-runtime model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f cold_inference_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, coldInf, argmaxes, argmaxValues, samples
  }
' "$RUN_LOG"

rm -f "$RUN_LOG"
