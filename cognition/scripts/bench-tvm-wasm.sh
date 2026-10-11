#!/usr/bin/env bash
# Bench harness for the composed TVM-in-wasm variant. Runs the M13.6
# composition (encoder + decoder plugged in via TVM's `system_lib_prefix`
# routing, wac-composed with `tvm-runtime-component.wasm`) through
# Node+JSPI's runtime-guest, times N iterations, and emits a `BENCH:`
# summary line in the same shape `scripts/bench-ort-vs-tvm.sh` consumes.
#
# Cross-reference: `docs/milestone-13-plan.md` §1 (definition of done
# item 7), §4 sub-task 13.8.
#
# Unlike `scripts/bench-ort-vs-tvm.sh` (which runs two native-host
# provider variants side-by-side under `cargo test`), this script drives
# a Node.js bench script — the composed wasm has no native-host peer to
# compare against. The number this produces populates the third row of
# `docs/perf-ort-vs-tvm.md`'s comparison table (`tvm-wasm` vs
# `tvm-native` vs `ort-native`), which is the answer the ADR-0004 bet
# was actually about.
#
# ## One-shot per subprocess
#
# The tvm-runtime-component's dual-model variant only accepts 2
# `session::load` calls per instance (encoder / decoder, routed by load
# order). A second synthesize inside the same subprocess would trip a
# third load and fail. Each bench iteration therefore fresh-boots node,
# and this script aggregates the RUN: lines into medians.
#
# ## Usage
#
#   scripts/bench-tvm-wasm.sh              # 5 runs (default)
#   INFLECT_BENCH_RUNS=3 scripts/bench-tvm-wasm.sh
#
# ## Prerequisites (script SKIPs if any absent)
#
#   - Node 22+ (Node 26 default; Node 22 needs `--experimental-wasm-jspi`,
#     which this script passes explicitly).
#   - `web/public/runtime/inflect.runtime.tvm-wasm.wasm` — the fully-shimmed
#     composed wasm variant produced by
#     `scripts/compose-runtime.sh --provider=tvm-wasm`.
#   - `web/public/runtime/wasmcm_runtime_guest.wasm` produced by the
#     existing `npm run runtime:copy-assets` step.
#   - Inflect nano TVM sidecar at
#     `$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm/` — TVM Relax
#     bytecode + graph-io.json (produced by inflect-tvm-kernel's
#     `tvm_compile.py`).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
COMPOSED_TVM_WASM="$PUBLIC_RUNTIME/inflect.runtime.tvm-wasm.wasm"
RUNTIME_GUEST="$PUBLIC_RUNTIME/wasmcm_runtime_guest.wasm"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-tvm-wasm.mjs"

INFLECT_TTS_ROOT="${INFLECT_TTS_ROOT:-$HOME/git/inflect-tts}"
NANO_TVM_DIR="$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm"

skip() {
  echo "SKIP bench-tvm-wasm: $1" >&2
  echo "     see docs/milestone-13-plan.md §4 sub-tasks 13.6 (composition)" >&2
  echo "     and 13.7 (test harness) for how to unblock." >&2
  exit 0
}

# Preflight.
[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$COMPOSED_TVM_WASM" ] || skip "composed artifact missing: $COMPOSED_TVM_WASM (M13.6)"
[ -f "$RUNTIME_GUEST" ] || skip "runtime-guest missing: $RUNTIME_GUEST (run npm run runtime:copy-assets)"
[ -f "$NANO_TVM_DIR/encoder.so" ] || skip "nano TVM encoder missing: $NANO_TVM_DIR/encoder.so (set INFLECT_TTS_ROOT)"
[ -f "$NANO_TVM_DIR/decoder.so" ] || skip "nano TVM decoder missing: $NANO_TVM_DIR/decoder.so (set INFLECT_TTS_ROOT)"
[ -f "$NANO_TVM_DIR/graph-io.json" ] || skip "nano TVM graph-io.json missing: $NANO_TVM_DIR/graph-io.json"

# Node version check — 22+ required for JSPI. Node 22-25 need
# `--experimental-wasm-jspi`; Node 26+ ships it on by default and
# rejects the flag.
NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  skip "node $NODE_MAJOR is too old for JSPI; need Node 22+ (Node 26 default)"
fi
NODE_FLAGS=()
if [ "$NODE_MAJOR" -lt 26 ]; then
  NODE_FLAGS+=(--experimental-wasm-jspi)
fi

echo "=== Running tvm-wasm bench ($RUNS runs) ===" >&2
echo "    composed:      $COMPOSED_TVM_WASM" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    nano TVM:      $NANO_TVM_DIR" >&2
echo >&2

# Each iteration is its own node subprocess (see script header for why).
# Collect all RUN: lines then compute medians in awk.
LOG="$(mktemp -t "bench-tvm-wasm.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  echo "--- run $i/$RUNS ---" >&2
  ITER_LOG="$(mktemp -t "bench-tvm-wasm.iter.XXXXXX")"
  if ! node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
    echo "bench-tvm-wasm: iteration $i failed:" >&2
    tail -40 "$LOG.stderr" >&2
    exit 1
  fi
  if RUN_LINE="$(grep -m1 '^RUN:' "$ITER_LOG")"; then
    echo "  $RUN_LINE" >&2
    echo "$RUN_LINE" >> "$LOG"
  else
    echo "bench-tvm-wasm: iteration $i produced no RUN: line" >&2
    cat "$ITER_LOG" >&2
    exit 1
  fi
  rm -f "$ITER_LOG"
done

# Aggregate medians and mins via awk.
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
    # Sort
    for (i = 1; i <= n; i++) for (j = i + 1; j <= n; j++) if (infArr[j] < infArr[i]) { t = infArr[i]; infArr[i] = infArr[j]; infArr[j] = t }
    for (i = 1; i <= m; i++) for (j = i + 1; j <= m; j++) if (wallArr[j] < wallArr[i]) { t = wallArr[i]; wallArr[i] = wallArr[j]; wallArr[j] = t }
    # Median
    if (n % 2 == 1) infMed = infArr[(n+1)/2]; else infMed = (infArr[n/2] + infArr[n/2+1]) / 2.0
    if (m % 2 == 1) wallMed = wallArr[(m+1)/2]; else wallMed = (wallArr[m/2] + wallArr[m/2+1]) / 2.0
    infMin = infArr[1]
    wallMin = wallArr[1]
    printf "BENCH: provider=tvm-wasm model=inflect-nano runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f md5=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, md5, samples
  }
' "$LOG")"

parse_field() {
  echo "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || echo "-"
}

echo >&2
echo "=== Summary ===" >&2
printf '%-10s %15s %15s %15s %15s %s\n' \
  "Provider" "inference_med" "inference_min" "wall_med" "wall_min" "md5"
echo "-----------------------------------------------------------------------------------------"
printf '%-10s %15s %15s %15s %15s %s\n' \
  "tvm-wasm" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" md5)"

# Echo the raw BENCH: line — mirrors bench-ort-vs-tvm.sh.
echo
echo "$BENCH_LINE"
