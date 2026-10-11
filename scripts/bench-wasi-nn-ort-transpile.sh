#!/usr/bin/env bash
# Option E Deployment Phase 1.2 — transpile-path bench wrapper.
#
# Sibling of `scripts/bench-wasi-nn-ort-webgpu.sh` (the interpreter
# path). Same fixture, same N-iter subprocess-per-iteration
# discipline, same `BENCH:` aggregation shape. Only difference: this
# script drives `web/test/bench-runtime-wasi-nn-ort-transpile.mjs`
# instead of `bench-runtime-wasi-nn-ort-webgpu.mjs`, which loads the
# wit-js-bindgen-transpiled `.mjs` module (produced by
# `scripts/transpile-runtime-ort.sh`) rather than the wasmcm-runtime-
# guest interpreter path.
#
# ## Usage
#
#   scripts/bench-wasi-nn-ort-transpile.sh            # 5 runs, warm mode
#   INFLECT_BENCH_RUNS=3 scripts/bench-wasi-nn-ort-transpile.sh
#
# ## What this captures TODAY (Phase 1.2)
#
# The Phase 1.2 driver has a stubbed WebGPU adapter (returns null) —
# see `bench-runtime-wasi-nn-ort-transpile.mjs` §"Phase 1.2 caveat" for
# the two Phase 2 handoff gaps (WebGPU bridge + fs-open fd
# translation). Consequently the `argmax=` field is expected to be
# `-1` (guest-err outcome) and the `warm_inference_ms_median` is a
# guest-err path timing, NOT a real inference timing.
#
# The load-bearing measurements Phase 1.2 CAN capture:
#   * `compile_ms`      — wit-js-bindgen module import / compile cost
#   * `instantiate_ms`  — chain-instantiate cost across all core modules
#   * `promising_reachable` — proves the JSPI escape hatch is available
#   * `outcome`         — probe classification (guest-err / ok / threw)
#
# Once the Phase 2 WebGPU bridge lands, this script becomes the A/B
# counterpart to bench-wasi-nn-ort-webgpu.sh for the full-inference
# ratio computation.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
TRANSPILED="$PUBLIC_RUNTIME/wasi-nn-ort-smoke.runtime.transpiled.mjs"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-wasi-nn-ort-transpile.mjs"

ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
FIXTURE_DIR="$ORT_WASM_ROOT/tests/fixtures"

skip() {
  echo "SKIP bench-wasi-nn-ort-transpile: $1" >&2
  echo "     see docs/wasmcm-interpreter-replacement-option-e-deployment-phase1.md" >&2
  echo "     for the Phase 1 deployment story." >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$TRANSPILED" ] || skip "transpiled artifact missing: $TRANSPILED (run scripts/transpile-runtime-ort.sh)"
[ -f "$FIXTURE_DIR/mobilenetv2.ort" ] || skip "MobileNetV2 fixture missing: $FIXTURE_DIR/mobilenetv2.ort (set ORT_WASM_ROOT)"
[ -f "$FIXTURE_DIR/mobilenetv2_sample.bin" ] || skip "MobileNetV2 input fixture missing: $FIXTURE_DIR/mobilenetv2_sample.bin"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  skip "node $NODE_MAJOR is too old for JSPI; need Node 22+ (Node 26 default)"
fi
NODE_FLAGS=()
if [ "$NODE_MAJOR" -lt 26 ]; then
  NODE_FLAGS+=(--experimental-wasm-jspi)
fi

LOADAVG_AT_START="$(uptime | sed -E 's/.*load averages?: //' | awk '{print $1}')"

echo "=== Running wasi-nn-ort-transpile bench ($RUNS runs) ===" >&2
echo "    transpiled:    $TRANSPILED ($(du -h "$TRANSPILED" | cut -f1))" >&2
echo "    fixture dir:   $FIXTURE_DIR" >&2
echo "    load-avg (1m): $LOADAVG_AT_START" >&2
echo >&2

LOG="$(mktemp -t "bench-wasi-nn-ort-transpile.log.XXXXXX")"
HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"

for i in $(seq 1 "$RUNS"); do
  echo "--- run $i/$RUNS ---" >&2
  ITER_LOG="$(mktemp -t "bench-wasi-nn-ort-transpile.iter.XXXXXX")"
  if ! node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
    echo "bench-wasi-nn-ort-transpile: iteration $i failed (see $LOG.stderr)" >&2
    tail -20 "$LOG.stderr" >&2
    exit 1
  fi
  if RUN_LINE="$(grep -m1 '^RUN:' "$ITER_LOG")"; then
    echo "  $RUN_LINE" >&2
    echo "ITER=$i $RUN_LINE" >> "$LOG"
  else
    echo "bench-wasi-nn-ort-transpile: iteration $i produced no RUN: line" >&2
    cat "$ITER_LOG" >&2
    exit 1
  fi
  rm -f "$ITER_LOG"
done

LOADAVG_AT_END="$(uptime | sed -E 's/.*load averages?: //' | awk '{print $1}')"

# Aggregate — mirror bench-wasi-nn-ort-webgpu.sh's cold/warm split shape.
BENCH_LINE="$(awk -v runs="$RUNS" -v harness_sha="$HARNESS_SHA" \
  -v load_avg_start="$LOADAVG_AT_START" -v load_avg_end="$LOADAVG_AT_END" '
  /^ITER=[0-9]+ RUN:/ {
    iter = 0 + substr($1, 6)
    if (iter > max_iter) max_iter = iter
    for (i = 3; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")      { inference_ord[iter] = v + 0 }
      else if (k == "wall_ms")      { wall_ord[iter] = v + 0 }
      else if (k == "compile_ms")   { compile_ord[iter] = v + 0 }
      else if (k == "instantiate_ms") { instantiate_ord[iter] = v + 0 }
      else if (k == "argmax")       argmax = v
      else if (k == "argmax_value") argmax_value = v
      else if (k == "samples")      samples = v
      else if (k == "outcome")      outcome_last = v
      else if (k == "promising_reachable") promising_reachable = v
    }
  }
  function median(arr, n,   sorted, i, j, t) {
    for (i = 1; i <= n; i++) sorted[i] = arr[i]
    for (i = 1; i <= n; i++) for (j = i + 1; j <= n; j++) if (sorted[j] < sorted[i]) { t = sorted[i]; sorted[i] = sorted[j]; sorted[j] = t }
    if (n % 2 == 1) return sorted[(n+1)/2]
    return (sorted[n/2] + sorted[n/2+1]) / 2.0
  }
  function minv(arr, n,   m, i) { m = arr[1]; for (i = 2; i <= n; i++) if (arr[i] < m) m = arr[i]; return m }
  END {
    cold_inf = (max_iter >= 1) ? inference_ord[1] : 0
    cold_wall = (max_iter >= 1) ? wall_ord[1] : 0
    cold_instantiate = (max_iter >= 1) ? instantiate_ord[1] : 0
    cold_compile = (max_iter >= 1) ? compile_ord[1] : 0
    warm_n = 0
    for (k = 2; k <= max_iter; k++) if (k in inference_ord) { warm_n++; warm_inf[warm_n] = inference_ord[k]; warm_wall[warm_n] = wall_ord[k]; warm_inst[warm_n] = instantiate_ord[k]; warm_comp[warm_n] = compile_ord[k] }
    if (warm_n > 0) {
      warm_inf_med = median(warm_inf, warm_n)
      warm_wall_med = median(warm_wall, warm_n)
      warm_inst_med = median(warm_inst, warm_n)
      warm_comp_med = median(warm_comp, warm_n)
      warm_inst_min = minv(warm_inst, warm_n)
    } else {
      warm_inf_med = 0; warm_wall_med = 0; warm_inst_med = 0; warm_comp_med = 0; warm_inst_min = 0
    }
    warm_low_conf = (warm_n < 3) ? "true" : "false"
    printf "BENCH: provider=wasi-nn-ort-transpile model=mobilenetv2 runs=%d ", runs
    printf "warm_inference_ms_median=%.1f warm_wall_ms_median=%.1f ", warm_inf_med, warm_wall_med
    printf "warm_instantiate_ms_median=%.1f warm_instantiate_ms_min=%.1f warm_compile_ms_median=%.1f ", warm_inst_med, warm_inst_min, warm_comp_med
    printf "cold_inference_ms=%.1f cold_wall_ms=%.1f cold_instantiate_ms=%.1f cold_compile_ms=%.1f ", cold_inf, cold_wall, cold_instantiate, cold_compile
    printf "warm_samples=%d warm_low_confidence=%s ", warm_n, warm_low_conf
    printf "harness_sha=%s outcome=%s promising_reachable=%s ", harness_sha, outcome_last, promising_reachable
    printf "argmax=%s argmax_expected=%d ", argmax, 470
    printf "load_avg_1m_start=%s load_avg_1m_end=%s\n", load_avg_start, load_avg_end
  }
' "$LOG")"

echo >&2
echo "=== Summary ===" >&2
echo "  $BENCH_LINE" >&2
echo
echo "$BENCH_LINE"
