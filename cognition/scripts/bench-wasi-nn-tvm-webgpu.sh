#!/usr/bin/env bash
# Bench harness for the M16 wasi:nn-tvm satisfier — hybrid variant
# (encoder on CPU-wasm, decoder on WebGPU under the wasi:nn seam).
#
# Runs the composed wasi:nn smoke artifact
# (`wasi-nn-smoke-hybrid.runtime.wasm` — the smoke CONSUMER wac-plugged
# onto cognition's wasi-nn-tvm PROVIDER stack from M16.9) through
# Node+JSPI's runtime-guest + a Node-side WebGPU provider, times N
# iterations, and emits a `BENCH:` summary line in the same shape
# `scripts/bench-tvm-webgpu.sh` consumes.
#
# Cross-reference: `docs/milestone-16-plan.md` §10 (M16.10 bench task),
# `docs/perf-ort-vs-tvm.md` (targets a new wasi:nn row alongside the
# M15 re-bench tvm-webgpu rows).
#
# ## What this benches (Path A per M16.10 plan)
#
# The wasi:nn smoke consumer drives the satisfier with SYNTHETIC
# decoder-only inputs (sine-curve z_p / all-ones y_mask) — see
# `crates/wasi-nn-vits-smoke/src/lib.rs`. This measures the wasi:nn
# adapter's per-`compute` overhead + one full decoder pass on WebGPU,
# NOT the full text→audio pipeline the M14/M15 rows benchmark. The
# resulting number is a wasi:nn-seam baseline, not directly comparable
# to the M15 tvm-webgpu rows. See the perf-doc entry for the caveat
# and the ratio math that IS meaningful.
#
# ## One-shot per subprocess
#
# Same discipline as bench-tvm-webgpu.sh — the wasi:nn satisfier
# transitively imports the same dual-model tvm-runtime-component that
# only accepts 2 `session::load` calls per instance (encoder + decoder,
# eagerly loaded on first `graph::load` per M16.9.2). Each bench
# iteration is its own node subprocess; this script aggregates the
# RUN: lines into medians.
#
# ## Usage
#
#   scripts/bench-wasi-nn-tvm-webgpu.sh              # 5 runs (default)
#   INFLECT_BENCH_RUNS=3 scripts/bench-wasi-nn-tvm-webgpu.sh
#
# ## Prerequisites (script SKIPs if any absent)
#
#   - Node 22+ for JSPI (Node 26 default; Node 22 needs
#     `--experimental-wasm-jspi`).
#   - `web/public/runtime/wasi-nn-smoke-hybrid.runtime.wasm` — the composed
#     smoke artifact produced by
#     `scripts/compose-wasi-nn-smoke.sh --variant=hybrid`.
#   - `web/public/runtime/wasmcm_runtime_guest.wasm` (from
#     `npm run runtime:copy-assets`).
#   - Inflect nano TVM sidecar at
#     `$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm/`.
#   - `webgpu` npm package installed under `web/node_modules`.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
COMPOSED="$PUBLIC_RUNTIME/wasi-nn-smoke-hybrid.runtime.wasm"
RUNTIME_GUEST="$PUBLIC_RUNTIME/wasmcm_runtime_guest.wasm"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs"

INFLECT_TTS_ROOT="${INFLECT_TTS_ROOT:-$HOME/git/inflect-tts}"
NANO_TVM_DIR="$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm"

skip() {
  echo "SKIP bench-wasi-nn-tvm-webgpu: $1" >&2
  echo "     see docs/milestone-16-plan.md §10 for the M16.10 bench scope" >&2
  echo "     and scripts/compose-wasi-nn-smoke.sh for how to build the composed artifact." >&2
  exit 0
}

# Preflight.
[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$COMPOSED" ] || skip "composed artifact missing: $COMPOSED (run scripts/compose-wasi-nn-smoke.sh --variant=hybrid)"
[ -f "$RUNTIME_GUEST" ] || skip "runtime-guest missing: $RUNTIME_GUEST (run npm run runtime:copy-assets)"
[ -f "$NANO_TVM_DIR/encoder.so" ] || skip "nano TVM encoder missing: $NANO_TVM_DIR/encoder.so (set INFLECT_TTS_ROOT)"
[ -f "$NANO_TVM_DIR/decoder.so" ] || skip "nano TVM decoder missing: $NANO_TVM_DIR/decoder.so (set INFLECT_TTS_ROOT)"
[ -f "$NANO_TVM_DIR/graph-io.json" ] || skip "nano TVM graph-io.json missing: $NANO_TVM_DIR/graph-io.json"

# Stale-variant guard. `cargo build -p wasi-nn-tvm-component` does NOT
# regenerate the hybrid variant .wasm — that artifact is produced by
# crates/wasi-nn-tvm-component/scripts/build-vits-variant-hybrid.sh.
# The build script now stamps a src-sha next to the variant; we refuse
# to bench if the stamp doesn't match the current crate source (the
# exact stale-variant fingerprint the M16.10 bench pass tripped over —
# an earlier pass measured a stale variant while the Rust source had
# changed). Failing FAST + LOUD beats emitting a plausible-looking
# BENCH: line against yesterday's binary.
VARIANT_WASM="$ROOT/target/wasm32-wasip1/release/wasi-nn-tvm-hybrid.wasm"
VARIANT_STAMP="$VARIANT_WASM.srcsha"
SRC_SHA_HELPER="$ROOT/crates/wasi-nn-tvm-component/scripts/compute-src-sha.sh"
if [ -f "$SRC_SHA_HELPER" ] && [ -f "$VARIANT_WASM" ]; then
    CURRENT_SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    if [ ! -f "$VARIANT_STAMP" ]; then
        echo "bench-wasi-nn-tvm-webgpu: variant is unstamped — $VARIANT_STAMP missing." >&2
        echo "     rebuild it with:" >&2
        echo "         bash crates/wasi-nn-tvm-component/scripts/build-vits-variant-hybrid.sh" >&2
        echo "     then recompose:" >&2
        echo "         bash scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu" >&2
        echo "         bash scripts/compose-wasi-nn-smoke.sh --variant=hybrid" >&2
        exit 1
    fi
    STAMPED_SRC_SHA="$(cat "$VARIANT_STAMP" | tr -d '[:space:]')"
    if [ "$CURRENT_SRC_SHA" != "$STAMPED_SRC_SHA" ]; then
        echo "bench-wasi-nn-tvm-webgpu: variant is STALE." >&2
        echo "     $VARIANT_WASM was built from crate src-sha $STAMPED_SRC_SHA" >&2
        echo "     current wasi-nn-tvm-component src-sha is       $CURRENT_SRC_SHA" >&2
        echo "     rebuild it with:" >&2
        echo "         bash crates/wasi-nn-tvm-component/scripts/build-vits-variant-hybrid.sh" >&2
        echo "     then recompose:" >&2
        echo "         bash scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu" >&2
        echo "         bash scripts/compose-wasi-nn-smoke.sh --variant=hybrid" >&2
        exit 1
    fi
    # Secondary check: composed smoke artifact should not be older than
    # the variant wasm. mtime-based (cheap); catches the case where the
    # variant was rebuilt but compose-wasi-nn-smoke.sh wasn't rerun.
    if [ "$COMPOSED" -ot "$VARIANT_WASM" ]; then
        echo "bench-wasi-nn-tvm-webgpu: composed artifact is older than the variant." >&2
        echo "     $COMPOSED mtime is older than $VARIANT_WASM" >&2
        echo "     recompose it with:" >&2
        echo "         bash scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu" >&2
        echo "         bash scripts/compose-wasi-nn-smoke.sh --variant=hybrid" >&2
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

echo "=== Running wasi-nn-tvm-webgpu (hybrid) bench ($RUNS runs) ===" >&2
echo "    composed:      $COMPOSED" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    nano TVM:      $NANO_TVM_DIR" >&2
echo >&2

LOG="$(mktemp -t "bench-wasi-nn-tvm-webgpu.log.XXXXXX")"

# Harness identity — pinned into the BENCH: line so future comparisons
# can distinguish code drift (bench aggregator / driver / satisfier
# rebuilt) from warm-state drift (same code, different iteration order
# or system state). Prefer a short git rev; fall back to "unknown"
# under a tarball checkout.
HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"

for i in $(seq 1 "$RUNS"); do
  echo "--- run $i/$RUNS ---" >&2
  ITER_LOG="$(mktemp -t "bench-wasi-nn-tvm-webgpu.iter.XXXXXX")"
  if ! node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
    echo "bench-wasi-nn-tvm-webgpu: iteration $i failed:" >&2
    tail -40 "$LOG.stderr" >&2
    exit 1
  fi
  # Prefix each RUN:/CORR: line with the iteration number so the awk
  # aggregator can pick out cold (iter=1) from warm (iter>=2) reliably.
  # The awk pass strips the prefix before parsing the k=v pairs, so
  # downstream parsers of the BENCH: line are unaffected.
  if RUN_LINE="$(grep -m1 '^RUN:' "$ITER_LOG")"; then
    echo "  $RUN_LINE" >&2
    echo "ITER=$i $RUN_LINE" >> "$LOG"
  else
    echo "bench-wasi-nn-tvm-webgpu: iteration $i produced no RUN: line" >&2
    cat "$ITER_LOG" >&2
    exit 1
  fi
  # CORR: is the load-bearing correctness gate — cosine + max_abs_delta
  # + snr_db against the shipped reference waveform per
  # docs/tvm-webgpu-tail-nondeterminism-investigation.md. A missing
  # CORR: line means the driver skipped it (regression); a `pass=false`
  # means the tolerance thresholds were breached (driver would already
  # have exited non-zero, but belt-and-braces here in case a future
  # driver rev demotes the exit code).
  if CORR_LINE="$(grep -m1 '^CORR:' "$ITER_LOG")"; then
    echo "  $CORR_LINE" >&2
    echo "ITER=$i $CORR_LINE" >> "$LOG"
    if echo "$CORR_LINE" | grep -q 'pass=false'; then
      echo "bench-wasi-nn-tvm-webgpu: iteration $i failed correctness gate:" >&2
      echo "  $CORR_LINE" >&2
      exit 1
    fi
  else
    echo "bench-wasi-nn-tvm-webgpu: iteration $i produced no CORR: line" >&2
    cat "$ITER_LOG" >&2
    exit 1
  fi
  rm -f "$ITER_LOG"
done

BENCH_LINE="$(awk -v runs="$RUNS" -v harness_sha="$HARNESS_SHA" '
  # Every RUN:/CORR: line has been prefixed with ITER=<n> by the outer
  # for-loop; use that as the ordered key so cold (iter=1) can be split
  # from warm (iter>=2) even though awk `for (idx in ...)` order is
  # implementation-defined.
  /^ITER=/ {
    iter = 0 + substr($1, 6)
    if (iter > max_iter) max_iter = iter
  }
  /^ITER=[0-9]+ RUN:/ {
    for (i = 3; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")        { inference_ord[iter] = v + 0; inference[NR] = v + 0 }
      else if (k == "wall_ms")        { wall_ord[iter] = v + 0; wall[NR] = v + 0 }
      else if (k == "md5")            md5 = v
      else if (k == "md5_reference")  md5_ref = v
      else if (k == "samples")        samples = v
    }
  }
  /^ITER=[0-9]+ CORR:/ {
    for (i = 3; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "cosine")             corrCos = v
      else if (k == "max_abs_delta") corrMad = v
      else if (k == "snr_db")        corrSnr = v
      else if (k == "pass")          corrPass = v
    }
  }
  END {
    # Legacy median / min over ALL iterations — kept verbatim for
    # backward compat with any dashboard / doc that already parses the
    # inference_median_ms + inference_min_ms fields (see
    # docs/perf-ort-vs-tvm.md and existing perf-doc rows).
    n = 0
    for (idx in inference) { infArr[++n] = inference[idx] }
    m = 0
    for (idx in wall)      { wallArr[++m] = wall[idx] }
    for (i = 1; i <= n; i++) for (j = i + 1; j <= n; j++) if (infArr[j] < infArr[i]) { t = infArr[i]; infArr[i] = infArr[j]; infArr[j] = t }
    for (i = 1; i <= m; i++) for (j = i + 1; j <= m; j++) if (wallArr[j] < wallArr[i]) { t = wallArr[i]; wallArr[i] = wallArr[j]; wallArr[j] = t }
    if (n > 0) {
      if (n % 2 == 1) infMed = infArr[(n+1)/2]; else infMed = (infArr[n/2] + infArr[n/2+1]) / 2.0
      infMin = infArr[1]
    }
    if (m > 0) {
      if (m % 2 == 1) wallMed = wallArr[(m+1)/2]; else wallMed = (wallArr[m/2] + wallArr[m/2+1]) / 2.0
      wallMin = wallArr[1]
    }

    # New cold/warm split. cold = iter 1 (first subprocess, cold OS
    # page cache + cold GPU driver library load); warm_median =
    # median(iter 2..N) — steady-state per-subprocess cost. When
    # RUNS=1, only cold is meaningful; when RUNS=2, warm is a single
    # sample and is flagged low-confidence.
    cold_inf  = (max_iter >= 1) ? inference_ord[1] : 0
    cold_wall = (max_iter >= 1) ? wall_ord[1]      : 0
    warm_n = 0
    for (k = 2; k <= max_iter; k++) if (k in inference_ord) warm_inf_arr[++warm_n] = inference_ord[k]
    warm_m = 0
    for (k = 2; k <= max_iter; k++) if (k in wall_ord)      warm_wall_arr[++warm_m] = wall_ord[k]
    for (a = 1; a <= warm_n; a++) for (b = a + 1; b <= warm_n; b++) if (warm_inf_arr[b] < warm_inf_arr[a]) { t = warm_inf_arr[a]; warm_inf_arr[a] = warm_inf_arr[b]; warm_inf_arr[b] = t }
    for (a = 1; a <= warm_m; a++) for (b = a + 1; b <= warm_m; b++) if (warm_wall_arr[b] < warm_wall_arr[a]) { t = warm_wall_arr[a]; warm_wall_arr[a] = warm_wall_arr[b]; warm_wall_arr[b] = t }
    if (warm_n > 0) {
      if (warm_n % 2 == 1) warm_inf_med = warm_inf_arr[(warm_n + 1) / 2]; else warm_inf_med = (warm_inf_arr[warm_n / 2] + warm_inf_arr[warm_n / 2 + 1]) / 2.0
    } else {
      warm_inf_med = 0
    }
    if (warm_m > 0) {
      if (warm_m % 2 == 1) warm_wall_med = warm_wall_arr[(warm_m + 1) / 2]; else warm_wall_med = (warm_wall_arr[warm_m / 2] + warm_wall_arr[warm_m / 2 + 1]) / 2.0
    } else {
      warm_wall_med = 0
    }
    warm_low_conf = (warm_n < 3) ? "true" : "false"

    printf "BENCH: provider=wasi-nn-tvm-webgpu-hybrid model=inflect-nano runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f warm_inference_ms_median=%.1f cold_wall_ms=%.1f warm_wall_ms_median=%.1f warm_samples=%d warm_low_confidence=%s harness_sha=%s md5=%s md5_reference=%s samples=%s corr_cosine=%s corr_max_abs_delta=%s corr_snr_db=%s corr_pass=%s\n", runs, infMed, infMin, wallMed, wallMin, cold_inf, warm_inf_med, cold_wall, warm_wall_med, warm_n, warm_low_conf, harness_sha, md5, md5_ref, samples, corrCos, corrMad, corrSnr, corrPass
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
  "wasi-nn-tvm-webgpu-hybrid" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" md5)"
echo "  cold/warm:   cold_inference_ms=$(parse_field "$BENCH_LINE" cold_inference_ms)" \
  "warm_inference_ms_median=$(parse_field "$BENCH_LINE" warm_inference_ms_median)" \
  "(warm_samples=$(parse_field "$BENCH_LINE" warm_samples)" \
  "warm_low_confidence=$(parse_field "$BENCH_LINE" warm_low_confidence))"
echo "  harness_sha: $(parse_field "$BENCH_LINE" harness_sha)"
echo "  correctness: cosine=$(parse_field "$BENCH_LINE" corr_cosine)" \
  "max_abs_delta=$(parse_field "$BENCH_LINE" corr_max_abs_delta)" \
  "snr_db=$(parse_field "$BENCH_LINE" corr_snr_db)" \
  "pass=$(parse_field "$BENCH_LINE" corr_pass)" \
  "(reference md5=$(parse_field "$BENCH_LINE" md5_reference))"

echo
echo "$BENCH_LINE"
