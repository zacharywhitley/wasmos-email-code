#!/usr/bin/env bash
# LiteRT adopt-mode MobileNetV2 aggregator — cognition's wasm-static
# LiteRT wired through the wasmos-browser runtime-guest under Node.
# Sibling of `scripts/bench-litert-js.sh` (which benches Google's
# reference @litertjs/core against the SAME `.tflite` fixture) and
# `scripts/bench-wasi-nn-litert-static-xnnpack.sh` (which benches the
# same composed .wasm under raw `wasmtime run`).
#
# One-shot-per-subprocess discipline: spawns
# `web/test/bench-runtime-wasi-nn-litert-cpu.mjs` N times, aggregates
# the per-run `RUN:` lines into one `BENCH:` line matching the shape
# `scripts/bench-mobilenetv2-all-runtimes.sh` parses.
#
# ## What this measures
#
# Two spans per iteration (from the .mjs bench driver):
#   * `inference_ms` — JS-observed wall around the runtime-guest
#     `callExport('tegmentum:wasi-nn-litert-mobilenet-smoke/tester#run',
#     ...)` — includes the router-dispatch + wasi:nn ⟷ litert-runtime
#     bridge overhead the wasmos-browser lane adds on top of the same
#     wasm-static LiteRT computation the native lane runs.
#   * `wall_ms` — full script wall from `performance.now()` first call
#     through inference return: includes runtime-guest boot, composed
#     .wasm fetch/parse/instantiate, all router registrations.
#
# The 3-lane LiteRT comparison the cross-runtime aggregator surfaces:
#   litert       (native wasm-static under `wasmtime run`)
#   litert-runtime (this — same .wasm, through wasmos-browser runtime-guest)
#   litert-js    (Google's @litertjs/core, no wasmos-browser layer)
#
# The delta between `litert` and `litert-runtime` is pure wasmos-browser
# overhead (same computation, same delegate); the delta between
# `litert-runtime` and `litert-js` is our port + adopt-lane vs Google's
# native-Node runtime.
#
# ## Usage
#
#   scripts/bench-runtime-wasi-nn-litert-cpu.sh                  # 5 runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-runtime-wasi-nn-litert-cpu.sh
#   LITERT_MOBILENET_ROOT=/alt/path scripts/bench-runtime-wasi-nn-litert-cpu.sh
#
# ## Prereqs (script SKIPs if any absent — never hard-fail)
#
#   - Node 22+ for JSPI. Node 24+ ships JSPI on by default; Node 22
#     needs `--experimental-wasm-jspi` (see the bench driver header).
#   - `web/public/runtime/wasi-nn-litert-smoke-static-cpu.runtime.wasm` +
#     `wasmcm_runtime_guest.wasm` — produced by
#       bash scripts/compose-wasi-nn-litert-static-cpu.sh
#       bash scripts/compose-runtime.sh --provider=wasi-nn-litert-static-cpu
#   - Fixture at `$LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.{tflite,sample.bin}`.
#
# ## Root cause of the ~500-600ms per-inference cost (2026-08-23 finding)
#
# Measured with the warm-vs-cold split above: cold_wall_ms is only
# ~90-125ms higher than warm wall_median_ms. So wasmos-browser boot
# (runtime-guest instantiation + composed .wasm parse + import
# registration) is CHEAP — it's not the dominant cost.
#
# The bulk ~500ms is per-`tester#run` work inside the smoke crate:
# every call re-reads model bytes from wasi:filesystem preopen,
# re-creates the TFLite interpreter, allocates + writes the input
# tensor, dispatches inference, extracts + copies the output. Every
# component boundary crossing pays wit-bindgen canon-lift/canon-lower
# cost.
#
# Comparison points:
#   - Native `wasmtime run` on the same composed: ~62ms per iteration.
#     Same smoke crate work, but under a leaner runtime (no
#     wasmos-browser layer, no wit-js-bindgen canon crossing).
#   - LiteRT.js in Node: 21-28ms per warm inference. Different
#     runtime entirely — no smoke wrapper, no wasi:nn seam.
#
# So the ~10x gap between native-wasm-static and adopt-wasm-static
# is: (a) the wasmos-browser wit-js-bindgen canon-crossing per host
# call (biggest single suspect) + (b) the smoke crate's per-run
# interpreter re-creation. A future fix would land in EITHER
# wasmos-browser (batch canon crossings during a wasi:nn dispatch)
# OR the smoke crate (cache the interpreter across run() calls).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BENCH_DRIVER="$ROOT/web/test/bench-runtime-wasi-nn-litert-cpu.mjs"
COMPOSED_WASM="$ROOT/web/public/runtime/wasi-nn-litert-smoke-static-cpu.runtime.wasm"
RUNTIME_GUEST="$ROOT/web/public/runtime/wasmcm_runtime_guest.wasm"
LITERT_MOBILENET_ROOT="${LITERT_MOBILENET_ROOT:-$HOME/git/cognition-models/mobilenet-v2-litert}"

skip() {
  echo "SKIP litert-runtime: $1" >&2
  exit 0
}

[ -f "$BENCH_DRIVER" ]      || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$COMPOSED_WASM" ]     || skip "composed .wasm missing: $COMPOSED_WASM (run scripts/compose-runtime.sh --provider=wasi-nn-litert-static-cpu)"
[ -f "$RUNTIME_GUEST" ]     || skip "runtime-guest missing: $RUNTIME_GUEST (cd web && npm run runtime:copy-assets)"
[ -f "$LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.tflite" ]   || skip "fixture missing: $LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224.tflite"
[ -f "$LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224_sample.bin" ] || skip "fixture missing: $LITERT_MOBILENET_ROOT/mobilenet_v2_1.0_224_sample.bin"

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  skip "node $NODE_MAJOR too old for JSPI (need Node 22 with --experimental-wasm-jspi, or Node 24+)"
fi

# Detect whether we need --experimental-wasm-jspi. Node 24+ has JSPI
# on by default; Node 22-23 needs the flag. Node 25 is a lie — no such
# release; the split here matches the runtime-guest's requirement docs.
NODE_ARGS=()
if [ "$NODE_MAJOR" -lt 24 ]; then
  NODE_ARGS+=(--experimental-wasm-jspi)
fi

# Warm-vs-cold discipline (same as bench-ort-wasm-mobilenetv2-node.sh).
# Instead of spawning $RUNS subprocesses (each paying full runtime-guest
# boot + composed instantiation), spawn ONE subprocess with
# INFLECT_INNER_RUNS=$RUNS+1 and let the driver loop callExport().
# First RUN: line is `warm=0` (boot + first inference); subsequent
# lines are `warm=1` (steady-state per-inference cost). The aggregator
# separates cold_wall_ms from the warm inference_*_ms median so both
# signals stay visible.
INNER_RUNS=$((RUNS + 1))

echo "=== LiteRT adopt-mode MobileNetV2 through wasmos-browser (1 cold + $RUNS warm) ===" >&2
echo "    driver:        $BENCH_DRIVER" >&2
echo "    composed:      $COMPOSED_WASM" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    fixtures:      $LITERT_MOBILENET_ROOT" >&2
echo "    node flags:    ${NODE_ARGS[*]:-<none>}" >&2
echo "    inner runs:    $INNER_RUNS (1 cold + $RUNS warm, one subprocess)" >&2
echo >&2

RUN_LOG="$(mktemp -t "bench-runtime-litert-cpu.log.XXXXXX")"
ITER_STDOUT="$(mktemp -t "bench-runtime-litert-cpu.stdout.XXXXXX")"
ITER_STDERR="$(mktemp -t "bench-runtime-litert-cpu.stderr.XXXXXX")"

if ! INFLECT_INNER_RUNS="$INNER_RUNS" node "${NODE_ARGS[@]}" "$BENCH_DRIVER" \
       > "$ITER_STDOUT" 2> "$ITER_STDERR"; then
  echo "bench-runtime-wasi-nn-litert-cpu: driver failed:" >&2
  tail -30 "$ITER_STDERR" >&2
  exit 1
fi

# Driver SKIP path — honor if the driver bailed early with SKIP note.
if grep -q '^SKIP ' "$ITER_STDERR"; then
  cat "$ITER_STDERR" >&2
  rm -f "$ITER_STDOUT" "$ITER_STDERR" "$RUN_LOG"
  exit 0
fi

grep '^RUN:' "$ITER_STDOUT" > "$RUN_LOG" || true
if [ ! -s "$RUN_LOG" ]; then
  echo "bench-runtime-wasi-nn-litert-cpu: driver produced no RUN: lines" >&2
  tail -20 "$ITER_STDOUT" >&2
  exit 1
fi

# Echo each RUN: to stderr so users see per-iter progress.
i=0
while IFS= read -r line; do
  i=$((i + 1))
  echo "  run $i/$INNER_RUNS: $line" >&2
done < "$RUN_LOG"

rm -f "$ITER_STDOUT" "$ITER_STDERR"

# Aggregator — warm-only median (matching bench-ort-wasm-mobilenetv2
# -node.sh's discipline). Cold-first iteration's wall_ms (boot + first
# inference) is preserved as cold_wall_ms; steady-state per-inference
# is what feeds inference_median_ms + wall_median_ms.
BENCH_LINE="$(awk -v runs="$RUNS" -v provider="${LITERT_RUNTIME_PROVIDER_TAG:-litert-runtime-cpu-node}" '
  /^RUN:/ {
    warm = 0
    for (i = 2; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")        curInf = v + 0
      else if (k == "wall_ms")        curWall = v + 0
      else if (k == "warm")           warm = v + 0
      else if (k == "argmax")         argmaxSeen[v] = 1
      else if (k == "argmax_value")   argmaxValueSeen[v] = 1
      else if (k == "samples")        samples = v
    }
    if (warm == 0) {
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
    for (a in argmaxSeen) {
      if (argmaxes == "") argmaxes = a; else argmaxes = argmaxes "/" a
    }
    argmaxValues = ""
    for (v in argmaxValueSeen) {
      if (argmaxValues == "") argmaxValues = v; else argmaxValues = argmaxValues "/" v
    }
    printf "BENCH: provider=%s model=mobilenetv2 runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s\n", provider, runs, infMed, infMin, wallMed, wallMin, coldInf, coldWall, argmaxes, argmaxValues, samples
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
  "${LITERT_RUNTIME_PROVIDER_TAG:-litert-runtime-cpu-node}" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" argmax)" \
  "$(parse_field "$BENCH_LINE" argmax_value)"

echo
echo "$BENCH_LINE"

rm -f "$RUN_LOG"
