#!/usr/bin/env bash
# TVM MobileNetV2 WebGPU adopt-mode aggregator — TVM compiled to
# WebGPU + wasm32-wasip2 + composed through wasmos-browser +
# cognition's WebGpuHost. Sibling of bench-runtime-executorch-xnnpack.sh
# but with GPU acceleration via TVM's WGSL codegen.
#
# ## Warm-vs-cold discipline
#
# Runs ONE subprocess with $INNER_RUNS inner iterations (1 cold + N
# warm). The C runner's main() reads INFLECT_INNER_RUNS from env
# (allowlisted through web/src/runtime/speech.js's _ENV_ALLOWLIST_
# PREFIXES = ['INFLECT_', ...]) and loops the TVM inference that
# many times inside main(), keeping the RelaxVirtualMachine alive
# across iterations. Each iter emits a TVM_OUT line the driver
# parses to a RUN: line with warm=0/1 + inference_ms measured via
# clock_gettime(CLOCK_MONOTONIC) inside the C runner.
#
# Same shape as `bench-wasi-nn-tvm-mobilenet.sh` and
# `bench-ort-wasm-mobilenetv2-node.sh` — the awk aggregator that
# splits warm vs cold BENCH: fields is structurally identical.
#
# Why looping INSIDE main() rather than N wasi:cli/run calls: the
# wasi:cli/command spec runs main() once per instance; empirically
# calling wasi:cli/run@0.2.0#run twice on the same instance handle
# traps at wasi-libc's atexit / crt cleanup. See the runner
# `mobilenet_webgpu_test.c` header for details.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
INNER_RUNS=$((RUNS + 1))     # 1 cold + $RUNS warm

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

DRIVER="$ROOT/web/test/tvm-mobilenet-webgpu-runtime.headless.mjs"
COMPOSED="$ROOT/web/public/runtime/tvm-mobilenet-webgpu.runtime.wasm"
RUNTIME_GUEST="$ROOT/web/public/runtime/wasmcm_runtime_guest.wasm"
FIXTURE="${MOBILENET_FIXTURE_DIR:-$HOME/git/onnxruntime-wasm/tests/fixtures}/mobilenetv2_sample.bin"

skip() { echo "SKIP tvm-mobilenet-webgpu-runtime: $1" >&2; exit 0; }

[ -f "$DRIVER" ]         || skip "driver missing: $DRIVER"
[ -f "$COMPOSED" ]       || skip "composed .wasm missing: $COMPOSED (run scripts/compose-tvm-mobilenet-webgpu-runtime.sh)"
[ -f "$RUNTIME_GUEST" ]  || skip "runtime-guest missing: $RUNTIME_GUEST"
[ -f "$FIXTURE" ]        || skip "fixture missing: $FIXTURE"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
[ "$NODE_MAJOR" -ge 22 ] || skip "node $NODE_MAJOR too old for JSPI"
NODE_ARGS=()
[ "$NODE_MAJOR" -lt 24 ] && NODE_ARGS+=(--experimental-wasm-jspi)

echo "=== TVM MobileNetV2 WebGPU adopt-mode (1 cold + $RUNS warm, one subprocess) ===" >&2
echo "    composed:    $COMPOSED ($(du -h "$COMPOSED" | cut -f1))" >&2
echo "    driver:      $DRIVER" >&2
echo "    inner runs:  $INNER_RUNS (1 cold + $RUNS warm)" >&2
echo >&2

ITER_OUT="$(mktemp -t "bench-tvm-webgpu-adopt.iter.XXXXXX")"
RUN_LOG="$(mktemp -t "bench-tvm-webgpu-adopt.log.XXXXXX")"

if ! INFLECT_INNER_RUNS="$INNER_RUNS" node "${NODE_ARGS[@]}" "$DRIVER" > "$ITER_OUT" 2>&1; then
  echo "bench-runtime-tvm-mobilenet-webgpu: driver failed:" >&2
  tail -30 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 1
fi

grep '^RUN:' "$ITER_OUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "bench-runtime-tvm-mobilenet-webgpu: driver produced no RUN: lines" >&2
  tail -30 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 1
fi

i=0
while IFS= read -r line; do
  i=$((i + 1))
  echo "  run $i/$INNER_RUNS: $line" >&2
done < "$RUN_LOG"

rm -f "$ITER_OUT"

# Parse cold (first warm=0 line) + warm iterations (warm=1) — same
# awk shape as bench-wasi-nn-tvm-mobilenet.sh so the two rows
# emit structurally-identical BENCH: lines.
awk -v runs="$RUNS" '
  /^RUN:/ {
    warm = 0; curWall = 0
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
    printf "BENCH: provider=tvm-mobilenet-webgpu-runtime model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, coldInf, coldWall, argmaxes, argmaxValues, samples
  }
' "$RUN_LOG"

rm -f "$RUN_LOG"
