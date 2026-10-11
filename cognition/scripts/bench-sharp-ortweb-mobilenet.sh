#!/usr/bin/env bash
# sharp + onnxruntime-web MobileNetV2 aggregator — libvips
# preprocessing pipeline + Microsoft's OFFICIAL onnxruntime-web
# under Node.
#
# Fourth JS baseline row in `bench-mobilenetv2-all-runtimes.sh`.
# Sibling of `bench-onnxruntime-web.sh` (raw-bin baseline), this
# row represents "what a real Node dev would build today with
# libvips + a JS runtime" — the honest end-to-end story that
# includes image decode + resize + normalize + inference, not
# just hand-fed pre-normalized f32 bytes.
#
# ## Why this row exists
#
# The other JS baselines all hand-feed pre-normalized f32 `.bin`
# bytes as input tensors — that's artificially advantaged because
# real Node callers have JPEG / PNG images and need decode + resize
# + normalize before inference. This row measures the real
# preprocessing overhead libvips (via sharp) adds on top of ORT
# inference, so the "vs JS" perf story is honest about total
# end-to-end cost rather than just kernel time.
#
# ## What this measures
#
# Two spans per iteration (from
# `web/test/bench-sharp-ortweb-mobilenet.mjs`):
#   * `inference_ms` — JS-observed wall around the full pipeline:
#     sharp decode + resize (224x224 lanczos) + normalize (ImageNet
#     mean/std, NCHW) + `session.run(feeds)`.
#   * `wall_ms` — full script wall including sharp import,
#     onnxruntime-web import + init, session create, synthetic
#     image build.
#
# ## Fixture
#
# Synthetic 300x300 gradient RGB image encoded as PNG on each
# subprocess. Deterministic across runs — no external image fixture
# needed. Argmax stability across runs is the correctness gate.
#
# ## Usage
#
#   scripts/bench-sharp-ortweb-mobilenet.sh                    # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-sharp-ortweb-mobilenet.sh
#
# ## Prerequisites (script SKIPs if any absent — never hard-fail)
#
#   - Node 20+ (onnxruntime-web engines constraint).
#   - `web/node_modules/sharp` — install via `cd web && npm install`.
#   - `web/node_modules/onnxruntime-web` — install via
#     `cd web && npm install`.
#   - `$ORT_WASM_ROOT/tests/fixtures/mobilenetv2.onnx` — same
#     fixture the ort-web row uses (defaults to
#     `~/git/onnxruntime-wasm/tests/fixtures/`).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BENCH_DRIVER="$ROOT/web/test/bench-sharp-ortweb-mobilenet.mjs"
SHARP_DIR="$ROOT/web/node_modules/sharp"
ORT_WEB_DIR="$ROOT/web/node_modules/onnxruntime-web"
ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
FIXTURES_DIR="$ORT_WASM_ROOT/tests/fixtures"

skip() {
  echo "SKIP sharp-ortweb: $1" >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -d "$SHARP_DIR" ] || skip "sharp not installed: $SHARP_DIR (cd web && npm install)"
[ -d "$ORT_WEB_DIR/dist" ] || skip "onnxruntime-web not installed: $ORT_WEB_DIR/dist"
[ -f "$FIXTURES_DIR/mobilenetv2.onnx" ] || skip "fixture missing: $FIXTURES_DIR/mobilenetv2.onnx (set ORT_WASM_ROOT)"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 20 ]; then
  skip "node $NODE_MAJOR too old"
fi

echo "=== sharp + onnxruntime-web MobileNetV2 through Node ($RUNS runs, wasm EP CPU) ===" >&2
echo "    driver:    $BENCH_DRIVER" >&2
echo "    sharp:     $SHARP_DIR" >&2
echo "    ort dist:  $ORT_WEB_DIR/dist" >&2
echo "    fixtures:  $FIXTURES_DIR" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-sharp-ortweb.log.XXXXXX")"

for i in $(seq 1 "$RUNS"); do
  ITER_STDOUT="$(mktemp -t "bench-sharp-ortweb.iter.stdout.XXXXXX")"
  ITER_STDERR="$(mktemp -t "bench-sharp-ortweb.iter.stderr.XXXXXX")"

  if ! node "$BENCH_DRIVER" > "$ITER_STDOUT" 2> "$ITER_STDERR"; then
    echo "bench-sharp-ortweb-mobilenet: iteration $i failed:" >&2
    tail -30 "$ITER_STDERR" >&2
    exit 1
  fi

  if grep -q '^SKIP sharp-ortweb:' "$ITER_STDERR"; then
    cat "$ITER_STDERR" >&2
    rm -f "$ITER_STDOUT" "$ITER_STDERR" "$RUN_LOG"
    exit 0
  fi

  if ! RUN_LINE="$(grep -m1 '^RUN:' "$ITER_STDOUT")"; then
    echo "bench-sharp-ortweb-mobilenet: iteration $i produced no RUN: line" >&2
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
    printf "BENCH: provider=sharp-ortweb-node model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", runs, infMed, infMin, wallMed, wallMin, argmaxes, argmaxValues, samples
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
  "sharp-ortweb-node" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" argmax)" \
  "$(parse_field "$BENCH_LINE" argmax_value)"

echo
echo "$BENCH_LINE"

rm -f "$RUN_LOG"
