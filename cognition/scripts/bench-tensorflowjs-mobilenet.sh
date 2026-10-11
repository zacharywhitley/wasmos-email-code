#!/usr/bin/env bash
# TensorFlow.js MobileNetV2 aggregator — the GENERAL JS-inference floor.
#
# Third JS baseline row in `bench-mobilenetv2-all-runtimes.sh`. Where
# `litert-js` and `ort-web` each represent a single vendor's wasm
# runtime for a specific model format, this row uses `@tensorflow/tfjs`
# with the WASM backend and `@tensorflow-models/mobilenet` v2 — a
# stack-agnostic JS baseline for "what's a browser dev's default
# for image classification today?"
#
# Sibling of `scripts/bench-litert-js.sh` and
# `scripts/bench-onnxruntime-web.sh`. One-shot per subprocess,
# median/min aggregation into a BENCH: line whose field order
# matches `scripts/bench-mobilenetv2-all-runtimes.sh`.
#
# ## What this measures
#
# Two spans per iteration (from `web/test/bench-tensorflowjs-mobilenet.mjs`):
#   * `inference_ms` — JS-observed wall around `model.infer(tensor)`
#     + `.data()` copy-out. WASM backend explicitly registered; no
#     WebGL / CPU fallback. Input tensor is pre-materialised outside
#     the timed span.
#   * `wall_ms` — full script wall from `performance.now()` first
#     call through inference return. Includes tfjs imports, WASM
#     runtime instantiation, backend switch, model download
#     (from Google's TFHub storage bucket) + load.
#
# ## Model
#
# `@tensorflow-models/mobilenet` v2 (`load({version: 2, alpha: 1.0})`
# → MobileNetV2 1.0/224). Downloaded on first run and cached under
# the tfhub-storage cache dir; subsequent runs reuse it.
#
# ## Usage
#
#   scripts/bench-tensorflowjs-mobilenet.sh                    # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-tensorflowjs-mobilenet.sh
#
# ## Prerequisites (script SKIPs if any absent — never hard-fail)
#
#   - Node 20+.
#   - `web/node_modules/@tensorflow/tfjs`,
#     `web/node_modules/@tensorflow/tfjs-backend-wasm`,
#     `web/node_modules/@tensorflow-models/mobilenet` installed via
#     `cd web && npm install`.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BENCH_DRIVER="$ROOT/web/test/bench-tensorflowjs-mobilenet.mjs"
TFJS_DIR="$ROOT/web/node_modules/@tensorflow/tfjs"
TFJS_WASM_DIR="$ROOT/web/node_modules/@tensorflow/tfjs-backend-wasm"
MOBILENET_DIR="$ROOT/web/node_modules/@tensorflow-models/mobilenet"

skip() {
  echo "SKIP tfjs-mobilenet: $1" >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -d "$TFJS_DIR" ] || skip "@tensorflow/tfjs not installed: $TFJS_DIR (cd web && npm install)"
[ -d "$TFJS_WASM_DIR" ] || skip "@tensorflow/tfjs-backend-wasm not installed: $TFJS_WASM_DIR"
[ -d "$MOBILENET_DIR" ] || skip "@tensorflow-models/mobilenet not installed: $MOBILENET_DIR"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 20 ]; then
  skip "node $NODE_MAJOR too old"
fi

echo "=== TensorFlow.js MobileNetV2 through Node ($RUNS runs, WASM backend) ===" >&2
echo "    driver:      $BENCH_DRIVER" >&2
echo "    tfjs:        $TFJS_DIR" >&2
echo "    wasm binaries: $TFJS_WASM_DIR/dist" >&2
echo "    model:       @tensorflow-models/mobilenet v2 alpha=1.0" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-tfjs-mobilenet.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  ITER_STDOUT="$(mktemp -t "bench-tfjs-mobilenet.iter.stdout.XXXXXX")"
  ITER_STDERR="$(mktemp -t "bench-tfjs-mobilenet.iter.stderr.XXXXXX")"

  if ! node "$BENCH_DRIVER" > "$ITER_STDOUT" 2> "$ITER_STDERR"; then
    echo "bench-tensorflowjs-mobilenet: iteration $i failed:" >&2
    tail -30 "$ITER_STDERR" >&2
    exit 1
  fi

  if grep -q '^SKIP tfjs-mobilenet:' "$ITER_STDERR"; then
    cat "$ITER_STDERR" >&2
    rm -f "$ITER_STDOUT" "$ITER_STDERR" "$RUN_LOG"
    exit 0
  fi

  if ! RUN_LINE="$(grep -m1 '^RUN:' "$ITER_STDOUT")"; then
    echo "bench-tensorflowjs-mobilenet: iteration $i produced no RUN: line" >&2
    tail -20 "$ITER_STDOUT" >&2
    exit 1
  fi

  echo "  run $i/$RUNS: $RUN_LINE" >&2
  echo "$RUN_LINE" >> "$RUN_LOG"

  rm -f "$ITER_STDOUT" "$ITER_STDERR"
done

BENCH_LINE="$(awk -v runs="$RUNS" '
  /^RUN:/ {
    for (i = 2; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")        inference[NR] = v + 0
      else if (k == "wall_ms")        wall[NR] = v + 0
      else if (k == "argmax")         argmaxSeen[v] = 1
      else if (k == "argmax_value")   argmaxValueSeen[v] = 1
      else if (k == "samples")        samples = v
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
    argmaxes = ""
    for (a in argmaxSeen) {
      if (argmaxes == "") argmaxes = a; else argmaxes = argmaxes "/" a
    }
    argmaxValues = ""
    for (v in argmaxValueSeen) {
      if (argmaxValues == "") argmaxValues = v; else argmaxValues = argmaxValues "/" v
    }
    printf "BENCH: provider=tfjs-mobilenet-node model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, argmaxes, argmaxValues, samples
  }
' "$RUN_LOG")"

parse_field() {
  echo "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || echo "-"
}

echo >&2
echo "=== Summary ===" >&2
printf '%-40s %15s %15s %15s %15s %8s %14s\n' \
  "Provider" "inference_med" "inference_min" "wall_med" "wall_min" "argmax" "argmax_value"
echo "-----------------------------------------------------------------------------------------------------------------------"
printf '%-40s %15s %15s %15s %15s %8s %14s\n' \
  "tfjs-mobilenet-node" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" argmax)" \
  "$(parse_field "$BENCH_LINE" argmax_value)"

echo
echo "$BENCH_LINE"

rm -f "$RUN_LOG"
