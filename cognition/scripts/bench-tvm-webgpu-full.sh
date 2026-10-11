#!/usr/bin/env bash
# Bench harness for the full-WebGPU TVM variant — both encoder and
# decoder run on WebGPU. Sibling of `scripts/bench-tvm-webgpu.sh` (which
# benches the hybrid CPU-encoder + WebGPU-decoder variant).
#
# The runtime component this benches is
# `tvm-runtime-component-vits-webgpu-full.wasm` (built via
# `crates/tvm-runtime-component/scripts/build-vits-variant-webgpu-full.sh`
# with `TVM_ENABLE_WEBGPU=1 TVM_ENABLE_WEBGPU_FULL=1`), composed through
# the browser-lane adopt pipeline into
# `inflect.runtime.tvm-webgpu-full.wasm`.
#
# Cross-reference: `docs/milestone-14-plan.md` §4 sub-task 14.10,
# `docs/perf-ort-vs-tvm.md` (targets a 5th row alongside the hybrid).
#
# ## Follow-on requirements before this script can actually run
#
# 1. `scripts/compose-runtime.sh` needs a `--provider=tvm-webgpu-full`
#    entry that plugs `tvm-runtime-component-vits-webgpu-full.wasm`
#    into inference-provider-tvm and produces
#    `web/public/runtime/inflect.runtime.tvm-webgpu-full.wasm`.
# 2. `web/test/bench-runtime-tvm-webgpu-full.mjs` — one-shot bench driver
#    mirroring `bench-runtime-tvm-webgpu.mjs` but pointing at the
#    full-WebGPU composed artifact.
#
# Until both land, this script SKIPs with a message pointing here.
#
# ## Usage
#
#   scripts/bench-tvm-webgpu-full.sh              # 5 runs (default)
#   INFLECT_BENCH_RUNS=3 scripts/bench-tvm-webgpu-full.sh

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
COMPOSED_TVM_WEBGPU_FULL="$PUBLIC_RUNTIME/inflect.runtime.tvm-webgpu-full.wasm"
RUNTIME_GUEST="$PUBLIC_RUNTIME/wasmcm_runtime_guest.wasm"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-tvm-webgpu-full.mjs"

INFLECT_TTS_ROOT="${INFLECT_TTS_ROOT:-$HOME/git/inflect-tts}"
NANO_TVM_DIR="$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm"

skip() {
  echo "SKIP bench-tvm-webgpu-full: $1" >&2
  echo "     see docs/milestone-14-plan.md §4 sub-task 14.10 follow-on" >&2
  echo "     and this script's header for the two required pieces." >&2
  exit 0
}

# Preflight.
[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER (needs sibling of bench-runtime-tvm-webgpu.mjs)"
[ -f "$COMPOSED_TVM_WEBGPU_FULL" ] || skip "composed artifact missing: $COMPOSED_TVM_WEBGPU_FULL (needs scripts/compose-runtime.sh --provider=tvm-webgpu-full)"
[ -f "$RUNTIME_GUEST" ] || skip "runtime-guest missing: $RUNTIME_GUEST (run npm run runtime:copy-assets)"
[ -f "$NANO_TVM_DIR/encoder.so" ] || skip "nano TVM encoder missing: $NANO_TVM_DIR/encoder.so (set INFLECT_TTS_ROOT)"
[ -f "$NANO_TVM_DIR/decoder.so" ] || skip "nano TVM decoder missing: $NANO_TVM_DIR/decoder.so (set INFLECT_TTS_ROOT)"
[ -f "$NANO_TVM_DIR/graph-io.json" ] || skip "nano TVM graph-io.json missing: $NANO_TVM_DIR/graph-io.json"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  skip "node $NODE_MAJOR is too old for JSPI; need Node 22+ (Node 26 default)"
fi
NODE_FLAGS=()
if [ "$NODE_MAJOR" -lt 26 ]; then
  NODE_FLAGS+=(--experimental-wasm-jspi)
fi

echo "=== Running tvm-webgpu-full bench ($RUNS runs) ===" >&2
echo "    composed:      $COMPOSED_TVM_WEBGPU_FULL" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    nano TVM:      $NANO_TVM_DIR" >&2
echo >&2

LOG="$(mktemp -t "bench-tvm-webgpu-full.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  echo "--- run $i/$RUNS ---" >&2
  ITER_LOG="$(mktemp -t "bench-tvm-webgpu-full.iter.XXXXXX")"
  if ! node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
    echo "bench-tvm-webgpu-full: iteration $i failed:" >&2
    tail -40 "$LOG.stderr" >&2
    exit 1
  fi
  if RUN_LINE="$(grep -m1 '^RUN:' "$ITER_LOG")"; then
    echo "  $RUN_LINE" >&2
    echo "$RUN_LINE" >> "$LOG"
  else
    echo "bench-tvm-webgpu-full: iteration $i produced no RUN: line" >&2
    cat "$ITER_LOG" >&2
    exit 1
  fi
  rm -f "$ITER_LOG"
done

BENCH_LINE="$(awk -v runs="$RUNS" '
  /^RUN:/ {
    for (i = 2; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")   inference[NR] = v + 0
      else if (k == "wall_ms")   wall[NR] = v + 0
      else if (k == "md5")       md5 = v
      else if (k == "samples")   samples = v
    }
  }
  END {
    n = 0
    for (idx in inference) { infArr[++n] = inference[idx] }
    m = 0
    for (idx in wall)      { wallArr[++m] = wall[idx] }
    for (i = 1; i <= n; i++) for (j = i + 1; j <= n; j++) if (infArr[j] < infArr[i]) { t = infArr[i]; infArr[i] = infArr[j]; infArr[j] = t }
    for (i = 1; i <= m; i++) for (j = i + 1; j <= m; j++) if (wallArr[j] < wallArr[i]) { t = wallArr[i]; wallArr[i] = wallArr[j]; wallArr[j] = t }
    if (n % 2 == 1) infMed = infArr[(n+1)/2]; else infMed = (infArr[n/2] + infArr[n/2+1]) / 2.0
    if (m % 2 == 1) wallMed = wallArr[(m+1)/2]; else wallMed = (wallArr[m/2] + wallArr[m/2+1]) / 2.0
    infMin = infArr[1]
    wallMin = wallArr[1]
    printf "BENCH: provider=tvm-webgpu-full model=inflect-nano runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f md5=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, md5, samples
  }
' "$LOG")"

parse_field() {
  echo "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || echo "-"
}

echo >&2
echo "=== Summary ===" >&2
printf '%-20s %15s %15s %15s %15s %s\n' \
  "Provider" "inference_med" "inference_min" "wall_med" "wall_min" "md5"
echo "---------------------------------------------------------------------------------------------------"
printf '%-20s %15s %15s %15s %15s %s\n' \
  "tvm-webgpu-full" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" md5)"

echo
echo "$BENCH_LINE"
