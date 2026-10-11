#!/usr/bin/env bash
# Bench harness for the composed hybrid TVM-in-wasm + WebGPU-decoder
# variant. Runs the M14.8 composed dual-model variant
# (`inflect.runtime.tvm-webgpu.wasm` — encoder on CPU-wasm via M13's
# proven pipeline, decoder on WebGPU via M14.7's proven pipeline, wac-
# composed with `tvm-runtime-component-vits-webgpu.wasm`) through
# Node+JSPI's runtime-guest + a Node-side WebGPU provider
# (`webgpu` npm package -> wgpu-native), times N iterations, and emits
# a `BENCH:` summary line in the same shape `scripts/bench-tvm-wasm.sh`
# consumes.
#
# Cross-reference: `docs/milestone-14-plan.md` §4 sub-task 14.10,
# `docs/milestone-14-completion.md` §7.2, `docs/perf-ort-vs-tvm.md`
# 4th row.
#
# ## One-shot per subprocess
#
# Same discipline as bench-tvm-wasm.sh — the runtime component's
# dual-model variant only accepts 2 `session::load` calls per instance.
# Each bench iteration is its own node subprocess; this script
# aggregates the RUN: lines into medians.
#
# ## Usage
#
#   scripts/bench-tvm-webgpu.sh              # 5 runs (default)
#   INFLECT_BENCH_RUNS=3 scripts/bench-tvm-webgpu.sh
#
# ## Prerequisites (script SKIPs if any absent)
#
#   - Node 22+ for JSPI (Node 26 default; Node 22 needs
#     `--experimental-wasm-jspi`).
#   - `web/public/runtime/inflect.runtime.tvm-webgpu.wasm` — the fully-shimmed
#     composed hybrid variant produced by
#     `scripts/compose-runtime.sh --provider=tvm-webgpu`.
#   - `web/public/runtime/wasmcm_runtime_guest.wasm`.
#   - Inflect nano TVM sidecar at
#     `$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm/`.
#   - `webgpu` npm package installed under `web/node_modules` (see
#     `web/package.json`).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
COMPOSED_TVM_WEBGPU="$PUBLIC_RUNTIME/inflect.runtime.tvm-webgpu.wasm"
RUNTIME_GUEST="$PUBLIC_RUNTIME/wasmcm_runtime_guest.wasm"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-tvm-webgpu.mjs"

INFLECT_TTS_ROOT="${INFLECT_TTS_ROOT:-$HOME/git/inflect-tts}"
NANO_TVM_DIR="$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm"

skip() {
  echo "SKIP bench-tvm-webgpu: $1" >&2
  echo "     see docs/milestone-14-plan.md §4 sub-tasks 14.8 (runtime component)" >&2
  echo "     and 14.9 (composition + router) for how to unblock." >&2
  exit 0
}

# Preflight.
[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$COMPOSED_TVM_WEBGPU" ] || skip "composed artifact missing: $COMPOSED_TVM_WEBGPU (M14.9)"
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

echo "=== Running tvm-webgpu bench ($RUNS runs) ===" >&2
echo "    composed:      $COMPOSED_TVM_WEBGPU" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    nano TVM:      $NANO_TVM_DIR" >&2
echo >&2

LOG="$(mktemp -t "bench-tvm-webgpu.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  echo "--- run $i/$RUNS ---" >&2
  ITER_LOG="$(mktemp -t "bench-tvm-webgpu.iter.XXXXXX")"
  if ! node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
    echo "bench-tvm-webgpu: iteration $i failed:" >&2
    tail -40 "$LOG.stderr" >&2
    exit 1
  fi
  if RUN_LINE="$(grep -m1 '^RUN:' "$ITER_LOG")"; then
    echo "  $RUN_LINE" >&2
    echo "$RUN_LINE" >> "$LOG"
  else
    echo "bench-tvm-webgpu: iteration $i produced no RUN: line" >&2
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
    printf "BENCH: provider=tvm-webgpu-hybrid model=inflect-nano runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f md5=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, md5, samples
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
  "tvm-webgpu-hybrid" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" md5)"

echo
echo "$BENCH_LINE"
