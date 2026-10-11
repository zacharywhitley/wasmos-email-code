#!/usr/bin/env bash
# Bench harness for the M16 wasi:nn-tvm satisfier — full-WebGPU
# variant (encoder + decoder both dispatch through WebGPU under the
# wasi:nn seam). Sibling of `scripts/bench-wasi-nn-tvm-webgpu.sh`
# (hybrid); see that script's header for the shared context.
#
# Cross-reference: `docs/milestone-16-plan.md` §10 (M16.10 bench task),
# `docs/perf-ort-vs-tvm.md` (targets a full-variant wasi:nn row
# alongside the M15 re-bench tvm-webgpu-full row).
#
# ## Usage
#
#   scripts/bench-wasi-nn-tvm-webgpu-full.sh              # 5 runs (default)
#   INFLECT_BENCH_RUNS=3 scripts/bench-wasi-nn-tvm-webgpu-full.sh

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
COMPOSED="$PUBLIC_RUNTIME/wasi-nn-smoke-full.runtime.wasm"
RUNTIME_GUEST="$PUBLIC_RUNTIME/wasmcm_runtime_guest.wasm"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-wasi-nn-tvm-webgpu-full.mjs"

INFLECT_TTS_ROOT="${INFLECT_TTS_ROOT:-$HOME/git/inflect-tts}"
NANO_TVM_DIR="$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm"

skip() {
  echo "SKIP bench-wasi-nn-tvm-webgpu-full: $1" >&2
  echo "     see docs/milestone-16-plan.md §10 for the M16.10 bench scope" >&2
  echo "     and scripts/compose-wasi-nn-smoke.sh --variant=full for how to build the composed artifact." >&2
  exit 0
}

# Preflight.
[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$COMPOSED" ] || skip "composed artifact missing: $COMPOSED (run scripts/compose-wasi-nn-smoke.sh --variant=full)"
[ -f "$RUNTIME_GUEST" ] || skip "runtime-guest missing: $RUNTIME_GUEST (run npm run runtime:copy-assets)"
[ -f "$NANO_TVM_DIR/encoder.so" ] || skip "nano TVM encoder missing: $NANO_TVM_DIR/encoder.so (set INFLECT_TTS_ROOT)"
[ -f "$NANO_TVM_DIR/decoder.so" ] || skip "nano TVM decoder missing: $NANO_TVM_DIR/decoder.so (set INFLECT_TTS_ROOT)"
[ -f "$NANO_TVM_DIR/graph-io.json" ] || skip "nano TVM graph-io.json missing: $NANO_TVM_DIR/graph-io.json"

# Stale-variant guard — see the sibling bench-wasi-nn-tvm-webgpu.sh
# (hybrid) for the incident context and rationale. `cargo build` does
# not regenerate wasi-nn-tvm-full.wasm; the variant script does, and
# stamps a src-sha next to the wasm we compare against here.
VARIANT_WASM="$ROOT/target/wasm32-wasip1/release/wasi-nn-tvm-full.wasm"
VARIANT_STAMP="$VARIANT_WASM.srcsha"
SRC_SHA_HELPER="$ROOT/crates/wasi-nn-tvm-component/scripts/compute-src-sha.sh"
if [ -f "$SRC_SHA_HELPER" ] && [ -f "$VARIANT_WASM" ]; then
    CURRENT_SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    if [ ! -f "$VARIANT_STAMP" ]; then
        echo "bench-wasi-nn-tvm-webgpu-full: variant is unstamped — $VARIANT_STAMP missing." >&2
        echo "     rebuild it with:" >&2
        echo "         bash crates/wasi-nn-tvm-component/scripts/build-vits-variant-full.sh" >&2
        echo "     then recompose:" >&2
        echo "         bash scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu-full" >&2
        echo "         bash scripts/compose-wasi-nn-smoke.sh --variant=full" >&2
        exit 1
    fi
    STAMPED_SRC_SHA="$(cat "$VARIANT_STAMP" | tr -d '[:space:]')"
    if [ "$CURRENT_SRC_SHA" != "$STAMPED_SRC_SHA" ]; then
        echo "bench-wasi-nn-tvm-webgpu-full: variant is STALE." >&2
        echo "     $VARIANT_WASM was built from crate src-sha $STAMPED_SRC_SHA" >&2
        echo "     current wasi-nn-tvm-component src-sha is       $CURRENT_SRC_SHA" >&2
        echo "     rebuild it with:" >&2
        echo "         bash crates/wasi-nn-tvm-component/scripts/build-vits-variant-full.sh" >&2
        echo "     then recompose:" >&2
        echo "         bash scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu-full" >&2
        echo "         bash scripts/compose-wasi-nn-smoke.sh --variant=full" >&2
        exit 1
    fi
    if [ "$COMPOSED" -ot "$VARIANT_WASM" ]; then
        echo "bench-wasi-nn-tvm-webgpu-full: composed artifact is older than the variant." >&2
        echo "     $COMPOSED mtime is older than $VARIANT_WASM" >&2
        echo "     recompose it with:" >&2
        echo "         bash scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu-full" >&2
        echo "         bash scripts/compose-wasi-nn-smoke.sh --variant=full" >&2
        exit 1
    fi
fi

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  skip "node $NODE_MAJOR is too old for JSPI; need Node 22+ (Node 26 default)"
fi
NODE_FLAGS=()
if [ "$NODE_MAJOR" -lt 26 ]; then
  NODE_FLAGS+=(--experimental-wasm-jspi)
fi

echo "=== Running wasi-nn-tvm-webgpu-full bench ($RUNS runs) ===" >&2
echo "    composed:      $COMPOSED" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    nano TVM:      $NANO_TVM_DIR" >&2
echo >&2

LOG="$(mktemp -t "bench-wasi-nn-tvm-webgpu-full.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  echo "--- run $i/$RUNS ---" >&2
  ITER_LOG="$(mktemp -t "bench-wasi-nn-tvm-webgpu-full.iter.XXXXXX")"
  if ! node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
    echo "bench-wasi-nn-tvm-webgpu-full: iteration $i failed:" >&2
    tail -40 "$LOG.stderr" >&2
    exit 1
  fi
  if RUN_LINE="$(grep -m1 '^RUN:' "$ITER_LOG")"; then
    echo "  $RUN_LINE" >&2
    echo "$RUN_LINE" >> "$LOG"
  else
    echo "bench-wasi-nn-tvm-webgpu-full: iteration $i produced no RUN: line" >&2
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
    printf "BENCH: provider=wasi-nn-tvm-webgpu-full model=inflect-nano runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f md5=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, md5, samples
  }
' "$LOG")"

parse_field() {
  echo "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || echo "-"
}

echo >&2
echo "=== Summary ===" >&2
printf '%-30s %15s %15s %15s %15s %s\n' \
  "Provider" "inference_med" "inference_min" "wall_med" "wall_min" "md5"
echo "----------------------------------------------------------------------------------------------------------------"
printf '%-30s %15s %15s %15s %15s %s\n' \
  "wasi-nn-tvm-webgpu-full" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" md5)"

echo
echo "$BENCH_LINE"
