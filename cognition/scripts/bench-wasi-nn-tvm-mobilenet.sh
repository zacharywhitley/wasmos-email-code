#!/usr/bin/env bash
# Bench harness for the wasi:nn-tvm-mobilenet row — MobileNetV2
# through cognition's wasi:nn-TVM satisfier stack. Sibling of
# scripts/bench-wasi-nn-ort-webgpu.sh (ORT MobileNet via wasi:nn) but
# backed by TVM. Gives the aggregator a direct apples-to-apples
# comparison with `ort-wasi-nn`: SAME model, SAME fixture, SAME
# argmax gold (470 / 15205.5078), SAME seam — differs only in the
# provider (TVM vs ORT).
#
# ## Stack (4 pieces all landed)
#
#   (a) `scripts/tvm-compile-mobilenet-wasm.py`
#         → `~/git/cognition-models/mobilenet-v2-tvm/mobilenet_v2_wasm.tar`
#           (llvm-CPU target, wasm32-wasi host, `system_lib_prefix="mob_"`,
#            raw POSIX tar so satisfier's autodetect ustar peek works)
#   (b) `crates/tvm-runtime-component/scripts/build-mobilenet-variant.sh`
#         → `target/wasm32-wasip1/release/tvm-runtime-component-mobilenet.wasm`
#           (whole-archive-links mob_-prefixed kernels)
#   (c) `TVM_MODEL_VARIANT=mobilenet` cfg in tvm-runtime-component
#         (commit `1b362bf` — single-arm mob_ prefix table)
#   (d) `crates/wasi-nn-tvm-mobilenet-smoke/`
#         (mirror of ORT sibling; Autodetect encoding + `input_0`
#          positional name for raw-tar loads)
#
# Compose: `scripts/compose-wasi-nn-tvm-mobilenet.sh`
#   → `web/public/runtime/wasi-nn-tvm-mobilenet.runtime.wasm` (~15M)
#
# ## Warm-vs-cold discipline
#
# Runs ONE subprocess with $INNER_RUNS inner iterations (1 cold + N
# warm). The first iteration is cold — the MobilenetGraphCache in
# `crates/wasi-nn-tvm-mobilenet-smoke/src/lib.rs` is empty, so
# `graph::load` + `init_execution_context` fire from scratch. Every
# subsequent iteration is warm — the cache short-circuits both,
# landing directly at `ctx.compute`.
#
# Same shape as `bench-ort-wasm-mobilenetv2-node.sh`. BENCH: line
# reports the warm median in `inference_*_ms` and keeps the cold-
# start numbers under `cold_inference_ms` / `cold_wall_ms` so
# aggregators showing only the warm number don't lose cold info.
#
# Measured 2026-08-25 with INFLECT_INNER_RUNS=3:
#   iter=0 cold:    inference_ms=610.7   (cache miss, graph::load fires)
#   iter=1 warm:    inference_ms=288.4   (cache hit, direct to compute)
#   iter=2 warm:    inference_ms=294.6   (cache hit, direct to compute)
# ⇒ ~2.1× warm speedup, ~316ms saved per warm iteration.
#
# ## Usage
#
#   scripts/bench-wasi-nn-tvm-mobilenet.sh               # 5 warm runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-wasi-nn-tvm-mobilenet.sh
#
# `INFLECT_BENCH_RUNS` is the WARM iteration count. Total inner runs
# is $RUNS + 1 (the extra iteration is cold-of-subprocess).
#
# ## Prerequisites (SKIPs if absent)
#
#   - Node 22+ for JSPI (Node 26 default; Node 22 needs
#     `--experimental-wasm-jspi`).
#   - `web/public/runtime/wasi-nn-tvm-mobilenet.runtime.wasm` (from
#     `scripts/compose-wasi-nn-tvm-mobilenet.sh`).
#   - `web/public/runtime/wasmcm_runtime_guest.wasm` (from
#     `npm run runtime:copy-assets`).
#   - `web/test/bench-runtime-wasi-nn-tvm-mobilenet.mjs` — the Node
#     driver (mirror of bench-runtime-wasi-nn-ort-webgpu.mjs).
#   - Fixture dir `~/git/cognition-models/mobilenet-v2-tvm/` with
#     both `mobilenet_v2_wasm.tar` (from piece a) and
#     `mobilenetv2_sample.bin` (byte-copy from
#     `~/git/onnxruntime-wasm/tests/fixtures/`).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
INNER_RUNS=$((RUNS + 1))     # 1 cold + $RUNS warm

# Split-mode discipline (INFLECT_BENCH_SPLIT=1): the harness calls
# tester#run-split once — a single guest invocation that loads the
# graph once + times each of INFLECT_BENCH_STEADY_ITERS (default 10)
# compute() calls internally, returning session_load_ms +
# inference_ms_list. In that mode INFLECT_INNER_RUNS must be 1
# (subprocess-side outer loop is unused; the guest handles iters).
SPLIT_MODE="${INFLECT_BENCH_SPLIT:-0}"
if [ "$SPLIT_MODE" = "1" ]; then
  INNER_RUNS=1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
COMPOSED="$PUBLIC_RUNTIME/wasi-nn-tvm-mobilenet.runtime.wasm"
RUNTIME_GUEST="$PUBLIC_RUNTIME/wasmcm_runtime_guest.wasm"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-wasi-nn-tvm-mobilenet.mjs"
FIXTURE_ROOT="${MOBILENET_TVM_WASI_NN_ROOT:-$HOME/git/cognition-models/mobilenet-v2-tvm}"

skip() {
  echo "SKIP bench-wasi-nn-tvm-mobilenet: $1" >&2
  echo "     see scripts/compose-wasi-nn-tvm-mobilenet.sh header for the coordinated 4-piece stack" >&2
  exit 0
}

[ -f "$COMPOSED" ]        || skip "composed artifact missing: $COMPOSED (run scripts/compose-wasi-nn-tvm-mobilenet.sh)"
[ -f "$RUNTIME_GUEST" ]   || skip "runtime-guest missing: $RUNTIME_GUEST (run npm run runtime:copy-assets)"
[ -f "$BENCH_DRIVER" ]    || skip "bench driver missing: $BENCH_DRIVER"
[ -d "$FIXTURE_ROOT" ]    || skip "fixture dir missing: $FIXTURE_ROOT"
[ -f "$FIXTURE_ROOT/mobilenet_v2_wasm.tar" ]     || skip "$FIXTURE_ROOT/mobilenet_v2_wasm.tar missing (run scripts/tvm-compile-mobilenet-wasm.py)"
[ -f "$FIXTURE_ROOT/mobilenetv2_sample.bin" ]    || skip "$FIXTURE_ROOT/mobilenetv2_sample.bin missing (copy from ~/git/onnxruntime-wasm/tests/fixtures/)"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  skip "node $NODE_MAJOR too old for JSPI; need Node 22+"
fi
NODE_FLAGS=()
if [ "$NODE_MAJOR" -lt 26 ]; then
  NODE_FLAGS+=(--experimental-wasm-jspi)
fi

echo "=== wasi:nn-TVM MobileNet (1 cold + $RUNS warm, one subprocess) ===" >&2
echo "    composed:    $COMPOSED ($(du -h "$COMPOSED" | cut -f1))" >&2
echo "    driver:      $BENCH_DRIVER" >&2
echo "    inner runs:  $INNER_RUNS (1 cold + $RUNS warm)" >&2
echo >&2

ITER_OUT="$(mktemp -t "bench-wasi-nn-tvm-mobilenet.iter.XXXXXX")"
RUN_LOG="$(mktemp -t "bench-wasi-nn-tvm-mobilenet.log.XXXXXX")"

if ! INFLECT_INNER_RUNS="$INNER_RUNS" node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_OUT" 2>&1; then
  echo "bench-wasi-nn-tvm-mobilenet: driver failed:" >&2
  tail -30 "$ITER_OUT" >&2
  rm -f "$ITER_OUT" "$RUN_LOG"
  exit 1
fi

# Per-iter RUN: lines (one per inner run, with warm=0/1 tag).
grep '^RUN:' "$ITER_OUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "bench-wasi-nn-tvm-mobilenet: driver produced no RUN: lines" >&2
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
# awk shape as bench-ort-wasm-mobilenetv2-node.sh so the two rows
# emit structurally-identical BENCH: lines. In split mode (single
# RUN: line with session_load_ms + steady_inference_ms_*) the awk
# rebuilds the BENCH: line from those in-guest fields instead of
# the inner-loop cold/warm split.
awk -v runs="$RUNS" -v split_mode="$SPLIT_MODE" '
  /^RUN:/ {
    warm = 0; curWall = 0
    split_load = ""; split_med = ""; split_min = ""; split_iters = ""; split_first = ""
    for (i = 2; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")        curInf = v + 0
      else if (k == "wall_ms")        curWall = v + 0
      else if (k == "warm")           warm = v + 0
      else if (k == "argmax")         argmaxSeen[v] = 1
      else if (k == "argmax_value")   argmaxValueSeen[v] = 1
      else if (k == "samples")        samples = v
      else if (k == "session_load_ms")             split_load = v
      else if (k == "steady_inference_ms_median")  split_med = v
      else if (k == "steady_inference_ms_min")     split_min = v
      else if (k == "steady_iters")                split_iters = v
      else if (k == "steady_first_ms")             split_first = v
    }
    if (split_load != "") {
      # Split mode: the RUN: line already carries the split; capture
      # once and skip the cold/warm bucketing.
      splitLoad = split_load; splitMed = split_med; splitMin = split_min
      splitIters = split_iters; splitFirst = split_first
      coldInf = curInf; coldWall = curWall
    } else if (warm == 0) {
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
    if (splitLoad != "") {
      # Split-mode BENCH: line — the in-guest split becomes the
      # aggregator-level story; inference_median_ms mirrors the
      # in-guest steady_inference_ms_median so downstream shell
      # aggregators that only know `inference_median_ms` still see
      # the honest warm number.
      printf "BENCH: provider=wasi-nn-tvm-mobilenet model=mobilenetv2 runs=%d inference_median_ms=%.3f inference_min_ms=%.3f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f session_load_ms=%.1f steady_inference_ms_median=%.3f steady_inference_ms_min=%.3f steady_iters=%s steady_first_ms=%.1f argmax=%s argmax_value=%s samples=%s bench_mode=split\n", runs, splitMed, splitMin, coldWall, coldWall, coldInf, coldWall, splitLoad, splitMed, splitMin, splitIters, splitFirst, argmaxes, argmaxValues, samples
    } else {
      printf "BENCH: provider=wasi-nn-tvm-mobilenet model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, coldInf, coldWall, argmaxes, argmaxValues, samples
    }
  }
' "$RUN_LOG"

rm -f "$RUN_LOG"
