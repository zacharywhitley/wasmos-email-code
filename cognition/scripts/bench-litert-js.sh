#!/usr/bin/env bash
# LiteRT.js MobileNetV2 aggregator — Google's official @litertjs/core
# runtime driven through Node against the SAME `.tflite` + raw f32
# sample bytes cognition's native wasm-static LiteRT smoke uses.
#
# Sibling of `scripts/bench-ort-wasm-mobilenetv2-node.sh` — one-shot
# per subprocess, median/min aggregation into a `BENCH:` line whose
# field order matches `scripts/bench-mobilenetv2-all-runtimes.sh`.
#
# ## What this measures
#
# Two spans per iteration (from `web/test/bench-litert-js.mjs`):
#   * `inference_ms` — JS-observed wall around `model.run(inputTensor)`.
#     No wasmos-browser layer; @litertjs/core is a plain Emscripten
#     module loaded via our Node compat shim (see the bench driver's
#     header for why the shim is needed).
#   * `wall_ms` — full script wall from `performance.now()` first call
#     through inference return: includes module import, Emscripten
#     factory instantiation, environment setup, model compile.
#
# ## Usage
#
#   scripts/bench-litert-js.sh                        # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-litert-js.sh
#   LITERT_MOBILENET_ROOT=/alt/path scripts/bench-litert-js.sh
#
# ## Prerequisites (script SKIPs if any absent — never hard-fail)
#
#   - Node 20+ (@litertjs/core engines constraint).
#   - `web/node_modules/@litertjs/core` — install via
#     `cd web && npm install --save-dev @litertjs/core` (already listed
#     as a devDependency in web/package.json).
#   - `$LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.tflite` +
#     `mobilenet_v2_1.0_224_sample.bin` — same fixture the native
#     wasi-nn LiteRT lane uses (Phase 2.5b onward).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BENCH_DRIVER="$ROOT/web/test/bench-litert-js.mjs"
LITERT_CORE_DIR="$ROOT/web/node_modules/@litertjs/core"
LITERT_MOBILENET_ROOT="${LITERT_MOBILENET_ROOT:-$HOME/git/cognition-models/mobilenet-v2-litert}"

skip() {
  echo "SKIP litert-js: $1" >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -d "$LITERT_CORE_DIR/wasm" ] || skip "@litertjs/core not installed: $LITERT_CORE_DIR (cd web && npm install --save-dev @litertjs/core)"
[ -f "$LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.tflite" ] || skip "fixture missing: $LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.tflite"
[ -f "$LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224_sample.bin" ] || skip "fixture missing: $LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224_sample.bin"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 20 ]; then
  skip "node $NODE_MAJOR too old for @litertjs/core (engines: >=20)"
fi

echo "=== LiteRT.js MobileNetV2 through Node ($RUNS runs, @litertjs/core CPU/XNNPACK) ===" >&2
echo "    driver:      $BENCH_DRIVER" >&2
echo "    litert core: $LITERT_CORE_DIR" >&2
echo "    fixtures:    $LITERT_MOBILENET_ROOT" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-litert-js.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  ITER_STDOUT="$(mktemp -t "bench-litert-js.iter.stdout.XXXXXX")"
  ITER_STDERR="$(mktemp -t "bench-litert-js.iter.stderr.XXXXXX")"

  # LITERT_MOBILENET_ROOT is propagated through the environment; the
  # bench driver reads it itself.
  if ! node "$BENCH_DRIVER" > "$ITER_STDOUT" 2> "$ITER_STDERR"; then
    echo "bench-litert-js: iteration $i failed:" >&2
    tail -30 "$ITER_STDERR" >&2
    exit 1
  fi

  # Bench driver may print SKIP to stderr and exit 0 if prereqs vanish
  # mid-loop (unlikely but honor it — matches sibling scripts).
  if grep -q '^SKIP litert-js:' "$ITER_STDERR"; then
    cat "$ITER_STDERR" >&2
    rm -f "$ITER_STDOUT" "$ITER_STDERR" "$RUN_LOG"
    exit 0
  fi

  if ! RUN_LINE="$(grep -m1 '^RUN:' "$ITER_STDOUT")"; then
    echo "bench-litert-js: iteration $i produced no RUN: line" >&2
    tail -20 "$ITER_STDOUT" >&2
    exit 1
  fi

  echo "  run $i/$RUNS: $RUN_LINE" >&2
  echo "$RUN_LINE" >> "$RUN_LOG"

  rm -f "$ITER_STDOUT" "$ITER_STDERR"
done

# Aggregator — same shape as bench-ort-wasm-mobilenetv2-node.sh so the
# cross-runtime summary in scripts/bench-mobilenetv2-all-runtimes.sh
# can parse this row with the same regex.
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
    printf "BENCH: provider=litert-js-node model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, argmaxes, argmaxValues, samples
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
  "litert-js-node" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" argmax)" \
  "$(parse_field "$BENCH_LINE" argmax_value)"

echo
echo "$BENCH_LINE"

rm -f "$RUN_LOG"
