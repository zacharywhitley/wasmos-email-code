#!/usr/bin/env bash
# onnxruntime-web MobileNetV2 aggregator — Microsoft's OFFICIAL
# browser-side ONNX Runtime driven through Node against the SAME
# `.onnx` + raw f32 sample bytes cognition's wasi-nn-ort MobileNetV2
# lane reads from.
#
# Sibling of `scripts/bench-litert-js.sh` and
# `scripts/bench-ort-wasm-mobilenetv2-node.sh`. One-shot per subprocess,
# median/min aggregation into a BENCH: line whose field order matches
# `scripts/bench-mobilenetv2-all-runtimes.sh`.
#
# ## Why this row exists
#
# The existing `ort` row (`bench-ort-wasm-mobilenetv2-node.sh`)
# measures our own `@tegmentum/onnxruntime-wasm-js` — our JS wrapper
# around ORT-wasm. Comparing that against our wasi:nn-ORT lane is a
# self-comparison, not a real JS baseline. Microsoft's
# `onnxruntime-web` is what a browser dev would actually reach for
# today; this row establishes the honest external reference so
# "vs JS" comparisons on the ORT side stop being self-referential.
#
# ## What this measures
#
# Two spans per iteration (from `web/test/bench-onnxruntime-web.mjs`):
#   * `inference_ms` — JS-observed wall around `session.run(feeds)`.
#     No wasi:nn seam, no wasmos-browser, no component composition —
#     onnxruntime-web is a single Emscripten wasm module + a thin JS
#     wrapper.
#   * `wall_ms` — full script wall from `performance.now()` first call
#     through inference return: includes package import, wasm runtime
#     instantiation, session create.
#
# ## Usage
#
#   scripts/bench-onnxruntime-web.sh                       # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-onnxruntime-web.sh
#   ORT_WASM_ROOT=/alt/path scripts/bench-onnxruntime-web.sh
#
# ## Prerequisites (script SKIPs if any absent — never hard-fail)
#
#   - Node 20+ (onnxruntime-web engines constraint).
#   - `web/node_modules/onnxruntime-web` — install via
#     `cd web && npm install` (already listed as a dep in
#     web/package.json).
#   - Fixtures at `$ORT_WASM_ROOT/tests/fixtures/mobilenetv2.onnx`
#     + `mobilenetv2_sample.bin` — SAME fixture the native wasi-nn ORT
#     lane reads from.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BENCH_DRIVER="$ROOT/web/test/bench-onnxruntime-web.mjs"
ORT_WEB_DIR="$ROOT/web/node_modules/onnxruntime-web"
ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
FIXTURES_DIR="$ORT_WASM_ROOT/tests/fixtures"

skip() {
  echo "SKIP ort-web: $1" >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -d "$ORT_WEB_DIR/dist" ] || skip "onnxruntime-web not installed: $ORT_WEB_DIR (cd web && npm install)"
[ -f "$FIXTURES_DIR/mobilenetv2.onnx" ] || skip "fixture missing: $FIXTURES_DIR/mobilenetv2.onnx (set ORT_WASM_ROOT)"
[ -f "$FIXTURES_DIR/mobilenetv2_sample.bin" ] || skip "fixture missing: $FIXTURES_DIR/mobilenetv2_sample.bin"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 20 ]; then
  skip "node $NODE_MAJOR too old for onnxruntime-web (engines: >=20)"
fi

echo "=== onnxruntime-web MobileNetV2 through Node ($RUNS runs, wasm EP CPU) ===" >&2
echo "    driver:    $BENCH_DRIVER" >&2
echo "    ort dist:  $ORT_WEB_DIR/dist" >&2
echo "    fixtures:  $FIXTURES_DIR" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-ort-web.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  ITER_STDOUT="$(mktemp -t "bench-ort-web.iter.stdout.XXXXXX")"
  ITER_STDERR="$(mktemp -t "bench-ort-web.iter.stderr.XXXXXX")"

  if ! node "$BENCH_DRIVER" > "$ITER_STDOUT" 2> "$ITER_STDERR"; then
    echo "bench-onnxruntime-web: iteration $i failed:" >&2
    tail -30 "$ITER_STDERR" >&2
    exit 1
  fi

  if grep -q '^SKIP ort-web:' "$ITER_STDERR"; then
    cat "$ITER_STDERR" >&2
    rm -f "$ITER_STDOUT" "$ITER_STDERR" "$RUN_LOG"
    exit 0
  fi

  if ! RUN_LINE="$(grep -m1 '^RUN:' "$ITER_STDOUT")"; then
    echo "bench-onnxruntime-web: iteration $i produced no RUN: line" >&2
    tail -20 "$ITER_STDOUT" >&2
    exit 1
  fi

  echo "  run $i/$RUNS: $RUN_LINE" >&2
  echo "$RUN_LINE" >> "$RUN_LOG"

  rm -f "$ITER_STDOUT" "$ITER_STDERR"
done

# Aggregator — same shape as bench-litert-js.sh so the cross-runtime
# summary can parse this row with an identical regex.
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
    printf "BENCH: provider=ort-web-node model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, argmaxes, argmaxValues, samples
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
  "ort-web-node" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" argmax)" \
  "$(parse_field "$BENCH_LINE" argmax_value)"

echo
echo "$BENCH_LINE"

rm -f "$RUN_LOG"
