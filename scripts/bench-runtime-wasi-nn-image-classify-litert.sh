#!/usr/bin/env bash
# wasi-nn-image-classify + LiteRT adopt-mode MobileNetV2 aggregator.
#
# Sibling of `scripts/bench-runtime-wasi-nn-litert-xnnpack.sh` — same
# LiteRT lane through the same wasi:nn seam, but with real image
# decode + preprocessing via wasmos:image (sharp/libvips backend)
# on the wasm side instead of pre-normalized f32 bytes hand-fed
# through wasi:filesystem.
#
# ## Why this row exists
#
# The `sharp-ortweb` JS row (commit a8fe842) already covers "libvips
# + JS-native ORT runtime". This row is its wasm-through-wasi:nn
# sibling — the honest end-to-end story that includes image decode
# + resize + normalize + inference AND the full composition seam
# cost. Where sharp-ortweb runs sharp preprocessing directly in JS
# and ORT-wasm as a monolithic Emscripten module, this row runs
# sharp preprocessing through the `wasmos:image` WIT boundary and
# LiteRT inference through the `wasi:nn` WIT boundary.
#
# ## What this measures
#
# Two spans per iteration (from
# `web/test/bench-runtime-wasi-nn-image-classify-litert.mjs`):
#   * `inference_ms` — wall around the wasm-side `classify(image-path,
#     model-path)` call. Covers wasmos:image decode + resize + normalize
#     + NCHW reshape + wasi:nn set-input + compute + argmax. The full
#     wasi:nn-through-wasmos-image stack.
#   * `wall_ms` — first iter's full script wall including runtime-guest
#     boot + composed .wasm instantiate. Subsequent warm iters carry
#     `wall_ms == inference_ms`.
#
# ## Usage
#
#   scripts/bench-runtime-wasi-nn-image-classify-litert.sh                # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-runtime-wasi-nn-image-classify-litert.sh
#
# ## Prerequisites (script SKIPs if any absent — never hard-fail)
#
#   - Node 20+.
#   - `web/public/runtime/wasi-nn-image-classify-litert.runtime.wasm`
#     (produced by `scripts/compose-wasi-nn-image-classify-litert.sh`
#     + `scripts/compose-runtime.sh --provider=wasi-nn-image-classify-litert`).
#   - `web/node_modules/sharp` — install via `cd web && npm install`.
#   - `$LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.tflite`
#     (defaults to `~/git/cognition-models/mobilenet-v2-litert/`).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BENCH_DRIVER="$ROOT/web/test/bench-runtime-wasi-nn-image-classify-litert.mjs"
COMPOSED_WASM="$ROOT/web/public/runtime/wasi-nn-image-classify-litert.runtime.wasm"
RUNTIME_GUEST="$ROOT/web/public/runtime/wasmcm_runtime_guest.wasm"
SHARP_DIR="$ROOT/web/node_modules/sharp"
LITERT_MOBILENET_ROOT="${LITERT_MOBILENET_ROOT:-$HOME/git/cognition-models/mobilenet-v2-litert}"

skip() {
  echo "SKIP wasi-nn-image-classify-litert: $1" >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$COMPOSED_WASM" ] || skip "composed wasm missing: $COMPOSED_WASM (build via scripts/compose-runtime.sh --provider=wasi-nn-image-classify-litert)"
[ -f "$RUNTIME_GUEST" ] || skip "runtime-guest missing: $RUNTIME_GUEST"
[ -d "$SHARP_DIR" ] || skip "sharp not installed: $SHARP_DIR (cd web && npm install)"
[ -f "$LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.tflite" ] || skip "model fixture missing: $LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.tflite"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 20 ]; then
  skip "node $NODE_MAJOR too old"
fi

# Same one-subprocess-with-INFLECT_INNER_RUNS pattern as
# bench-runtime-wasi-nn-litert-cpu.sh — spawn ONE subprocess with
# 1 cold + N warm iterations so runtime-guest boot amortizes.
INNER_RUNS=$((RUNS + 1))

echo "=== wasi-nn-image-classify + LiteRT through wasmos-browser (1 cold + $RUNS warm) ===" >&2
echo "    driver:        $BENCH_DRIVER" >&2
echo "    composed:      $COMPOSED_WASM" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    fixtures:      $LITERT_MOBILENET_ROOT" >&2
echo "    inner runs:    $INNER_RUNS (1 cold + $RUNS warm, one subprocess)" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-image-classify-litert.log.XXXXXX")"
ITER_STDOUT="$(mktemp -t "bench-image-classify-litert.stdout.XXXXXX")"
ITER_STDERR="$(mktemp -t "bench-image-classify-litert.stderr.XXXXXX")"

if ! INFLECT_INNER_RUNS="$INNER_RUNS" node "$BENCH_DRIVER" \
       > "$ITER_STDOUT" 2> "$ITER_STDERR"; then
  echo "bench-runtime-wasi-nn-image-classify-litert: driver failed:" >&2
  tail -30 "$ITER_STDERR" >&2
  exit 1
fi

if grep -q '^SKIP ' "$ITER_STDERR"; then
  cat "$ITER_STDERR" >&2
  rm -f "$ITER_STDOUT" "$ITER_STDERR" "$RUN_LOG"
  exit 0
fi

grep '^RUN:' "$ITER_STDOUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "bench-runtime-wasi-nn-image-classify-litert: driver produced no RUN: lines" >&2
  tail -20 "$ITER_STDOUT" >&2
  exit 1
fi

i=0
while IFS= read -r line; do
  i=$((i + 1))
  echo "  run $i/$INNER_RUNS: $line" >&2
done < "$RUN_LOG"

# Aggregator — same shape as bench-runtime-wasi-nn-litert-cpu.sh:
# medians the warm=1 iters; carries the cold=0 iter to
# cold_inference_ms / cold_wall_ms fields for post-hoc analysis.
BENCH_LINE="$(awk -v runs="$RUNS" '
  /^RUN:/ {
    warm = 0
    inf = 0; wall = 0; ax = "-"; axv = "-"; samples = "-"
    for (i = 2; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")        inf = v + 0
      else if (k == "wall_ms")        wall = v + 0
      else if (k == "argmax")         ax = v
      else if (k == "argmax_value")   axv = v
      else if (k == "samples")        samples = v
      else if (k == "warm")           warm = v + 0
    }
    if (warm == 0) {
      cold_inf = inf; cold_wall = wall
    } else {
      infArr[++n_inf] = inf
      wallArr[++n_wall] = wall
    }
    axSeen[ax] = 1
    axvSeen[axv] = 1
    samplesTrack = samples
  }
  END {
    for (i = 1; i <= n_inf; i++) for (j = i + 1; j <= n_inf; j++) if (infArr[j] < infArr[i]) { t = infArr[i]; infArr[i] = infArr[j]; infArr[j] = t }
    for (i = 1; i <= n_wall; i++) for (j = i + 1; j <= n_wall; j++) if (wallArr[j] < wallArr[i]) { t = wallArr[i]; wallArr[i] = wallArr[j]; wallArr[j] = t }
    if (n_inf == 0) exit 1
    if (n_inf % 2 == 1) infMed = infArr[(n_inf+1)/2]; else infMed = (infArr[n_inf/2] + infArr[n_inf/2+1]) / 2.0
    if (n_wall % 2 == 1) wallMed = wallArr[(n_wall+1)/2]; else wallMed = (wallArr[n_wall/2] + wallArr[n_wall/2+1]) / 2.0
    axes = ""
    for (a in axSeen) { if (axes == "") axes = a; else axes = axes "/" a }
    axvs = ""
    for (v in axvSeen) { if (axvs == "") axvs = v; else axvs = axvs "/" v }
    printf "BENCH: provider=wasi-nn-image-classify-litert-node model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infArr[1], wallMed, wallArr[1], cold_inf, cold_wall, axes, axvs, samplesTrack
  }
' "$RUN_LOG")"

parse_field() {
  echo "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || echo "-"
}

echo >&2
echo "=== Summary ===" >&2
printf '%-50s %15s %15s %15s %15s %8s %14s\n' \
  "Provider" "inference_med" "inference_min" "wall_med" "wall_min" "argmax" "argmax_value"
echo "--------------------------------------------------------------------------------------------------------------------------------------"
printf '%-50s %15s %15s %15s %15s %8s %14s\n' \
  "wasi-nn-image-classify-litert-node" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" argmax)" \
  "$(parse_field "$BENCH_LINE" argmax_value)"

echo
echo "$BENCH_LINE"

rm -f "$RUN_LOG" "$ITER_STDOUT" "$ITER_STDERR"
