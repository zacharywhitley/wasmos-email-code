#!/usr/bin/env bash
# ═════════════════════════════════════════════════════════════════════
# DORMANT — bench harness for the wasi:nn ExecuTorch lane.
#
# Mirrors `scripts/bench-wasi-nn-ort-webgpu.sh` line-for-line: srcsha
# stale-variant guard, cold+warm dual reporting (per #283),
# `INFLECT_BENCH_COLD_OF_DAY` env-var support (per #286), `harness_sha`
# on the `BENCH:` line.
#
# This bench is DORMANT because the composed artifact it expects to
# load does not exist today. Peer's `executorch-runtime-component` +
# a `.pte` fixture are both v0.2+ deferred work. See:
#
#   * `crates/wasi-nn-executorch-mobilenet-smoke/README.md` — activation
#     checklist.
#   * `~/git/executorch-wasm/README.md` §"What's deferred to v0.2+"
#   * `docs/host-executorch-runtime-plan.md` §5.3 (C++ install) + §7
#     (fixture options).
#
# The preflight below refuses to run when the composed artifact or the
# `.pte` fixture is missing — printing an informative error rather
# than emitting a fictitious `BENCH:` line.
# ═════════════════════════════════════════════════════════════════════
#
# ## What this benches (once activated)
#
# The wasi-nn-executorch-mobilenet-smoke consumer drives the satisfier
# with `.pte` bytes + a fixture input, both read from a WASI preopen.
# Single-graph, single-compute path. Direct comparability to the ORT
# lane at scripts/bench-wasi-nn-ort-webgpu.sh — same output shape,
# same argmax correctness gate (once a MobileNetV2 `.pte` is landed).
#
# ## Usage (once activated)
#
#   scripts/bench-wasi-nn-executorch-webgpu.sh               # 5 runs, warm mode
#   INFLECT_BENCH_RUNS=3 scripts/bench-wasi-nn-executorch-webgpu.sh
#   INFLECT_BENCH_COLD_OF_DAY=1 scripts/bench-wasi-nn-executorch-webgpu.sh

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
COMPOSED="$PUBLIC_RUNTIME/wasi-nn-executorch-smoke.runtime.wasm"
RUNTIME_GUEST="$PUBLIC_RUNTIME/wasmcm_runtime_guest.wasm"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-wasi-nn-executorch-webgpu.mjs"

EXECUTORCH_WASM_ROOT="${EXECUTORCH_WASM_ROOT:-$HOME/git/executorch-wasm}"
FIXTURE_DIR="$EXECUTORCH_WASM_ROOT/tests/fixtures"

# ── DORMANT preflight ────────────────────────────────────────────────
#
# Unlike the ORT sibling which SKIPs (exit 0) when a fixture is missing,
# this bench EXITs 1 with an informative error — because "dormant" is a
# real state a CI runner should surface, not silently pass over. If you
# want the ORT-style SKIP semantics after activation, replace `exit 1`
# below with `exit 0` at that time.
dormant_error() {
    cat >&2 <<EOF

bench-wasi-nn-executorch-webgpu: DORMANT — cannot run.

Missing:
$1
This bench is scaffold-only today. See:
  crates/wasi-nn-executorch-mobilenet-smoke/README.md
  docs/host-executorch-runtime-plan.md §5.3, §7
  ~/git/executorch-wasm/README.md §"What's deferred to v0.2+"

To activate:
  1. Land peer's executorch-runtime-component (v0.2+).
  2. Land a .pte fixture at \$EXECUTORCH_WASM_ROOT/tests/fixtures/.
  3. Update fixture-shape constants at
       crates/wasi-nn-executorch-mobilenet-smoke/src/lib.rs (marked
       PLACEHOLDER — search "// PLACEHOLDER").
  4. bash scripts/compose-wasi-nn-executorch-smoke.sh
  5. Re-run this script.

EOF
    exit 1
}

MISSING=""
[ -f "$BENCH_DRIVER" ] || MISSING="$MISSING  - bench driver: $BENCH_DRIVER
"
[ -f "$COMPOSED" ] || MISSING="$MISSING  - composed artifact: $COMPOSED
    (run scripts/compose-wasi-nn-executorch-smoke.sh — currently DORMANT)
"
[ -f "$RUNTIME_GUEST" ] || MISSING="$MISSING  - runtime-guest: $RUNTIME_GUEST
    (run npm run runtime:copy-assets)
"
if [ ! -f "$FIXTURE_DIR/identity.pte" ] && [ ! -f "$FIXTURE_DIR/mobilenetv2.pte" ]; then
    MISSING="$MISSING  - .pte fixture: neither $FIXTURE_DIR/identity.pte
    nor $FIXTURE_DIR/mobilenetv2.pte present (set EXECUTORCH_WASM_ROOT
    to override — plan §7 items 3-5)
"
fi

if [ -n "$MISSING" ]; then
    dormant_error "$MISSING"
fi

# ═════════════════════════════════════════════════════════════════════
# Post-DORMANT execution path — mirrors bench-wasi-nn-ort-webgpu.sh
# line-for-line from this point on. All the srcsha guard + cold/warm
# dual reporting + INFLECT_BENCH_COLD_OF_DAY discipline lives here so
# activation doesn't require re-authoring the bench discipline.
# ═════════════════════════════════════════════════════════════════════

# Stale-variant guard.
SMOKE_WASM="$ROOT/target/wasm32-wasip1/release/wasi_nn_executorch_mobilenet_smoke.wasm"
SMOKE_STAMP="$SMOKE_WASM.srcsha"
SRC_SHA_HELPER="$ROOT/crates/wasi-nn-executorch-mobilenet-smoke/scripts/compute-src-sha.sh"
if [ -f "$SRC_SHA_HELPER" ] && [ -f "$SMOKE_WASM" ]; then
    CURRENT_SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    if [ ! -f "$SMOKE_STAMP" ]; then
        echo "bench-wasi-nn-executorch-webgpu: smoke is unstamped — $SMOKE_STAMP missing." >&2
        echo "     rebuild + recompose it with:" >&2
        echo "         bash scripts/compose-wasi-nn-executorch-smoke.sh" >&2
        exit 1
    fi
    STAMPED_SRC_SHA="$(cat "$SMOKE_STAMP" | tr -d '[:space:]')"
    if [ "$CURRENT_SRC_SHA" != "$STAMPED_SRC_SHA" ]; then
        echo "bench-wasi-nn-executorch-webgpu: smoke is STALE." >&2
        echo "     $SMOKE_WASM was built from crate src-sha $STAMPED_SRC_SHA" >&2
        echo "     current wasi-nn-executorch-mobilenet-smoke src-sha is $CURRENT_SRC_SHA" >&2
        echo "     rebuild + recompose it with:" >&2
        echo "         bash scripts/compose-wasi-nn-executorch-smoke.sh" >&2
        exit 1
    fi
    if [ "$COMPOSED" -ot "$SMOKE_WASM" ]; then
        echo "bench-wasi-nn-executorch-webgpu: composed artifact is older than the smoke wasm." >&2
        echo "     $COMPOSED mtime is older than $SMOKE_WASM" >&2
        echo "     recompose it with:" >&2
        echo "         bash scripts/compose-wasi-nn-executorch-smoke.sh" >&2
        exit 1
    fi
fi

NODE_MAJOR="$(node -e 'process.stdout.write(String(process.versions.node.split(".")[0]))' 2>/dev/null || echo 0)"
if [ "$NODE_MAJOR" -lt 22 ]; then
  echo "bench-wasi-nn-executorch-webgpu: node $NODE_MAJOR is too old for JSPI; need Node 22+" >&2
  exit 1
fi
NODE_FLAGS=()
if [ "$NODE_MAJOR" -lt 26 ]; then
  NODE_FLAGS+=(--experimental-wasm-jspi)
fi

# ---- Cold-of-day pre-flight (opt-in via INFLECT_BENCH_COLD_OF_DAY=1) ----
# Identical structure to bench-wasi-nn-ort-webgpu.sh — read the ORT
# sibling's inline commentary for the eviction rationale. Kept here so
# the ExecuTorch lane produces byte-comparable BENCH: lines under
# cold-of-day mode.
COLD_OF_DAY="${INFLECT_BENCH_COLD_OF_DAY:-0}"
COD_METAL="${INFLECT_BENCH_COLD_OF_DAY_METAL:-1}"
COD_SUDO="${INFLECT_BENCH_COLD_OF_DAY_SUDO:-1}"
BENCH_MODE="warm"
COD_PURGE_OK="skipped"
COD_METAL_OK="skipped"
COD_DAWN_OK="skipped"
COD_NOTES=""

if [ "$COLD_OF_DAY" = "1" ]; then
  BENCH_MODE="cold-of-day"
  echo "=== INFLECT_BENCH_COLD_OF_DAY=1 pre-flight ===" >&2

  if [ "$COD_SUDO" = "1" ]; then
    if [ "$(uname -s)" = "Darwin" ]; then
      if command -v purge >/dev/null 2>&1; then
        if sudo -n purge 2>/dev/null; then
          COD_PURGE_OK="yes"
          echo "    [1/3] sudo purge: evicted OS page cache" >&2
        else
          COD_PURGE_OK="no-sudo"
          echo "    [1/3] sudo purge: FAILED (sudo requires password)" >&2
          echo "          run 'sudo -v' first, or set INFLECT_BENCH_COLD_OF_DAY_SUDO=0" >&2
        fi
      else
        COD_PURGE_OK="no-purge-cmd"
        echo "    [1/3] sudo purge: SKIPPED (macOS purge command missing)" >&2
      fi
    elif [ "$(uname -s)" = "Linux" ] && [ -w /proc/sys/vm/drop_caches ]; then
      if echo 3 > /proc/sys/vm/drop_caches 2>/dev/null; then
        COD_PURGE_OK="yes"
        echo "    [1/3] drop_caches: evicted OS page cache" >&2
      else
        COD_PURGE_OK="no"
        echo "    [1/3] drop_caches: FAILED (need root)" >&2
      fi
    else
      COD_PURGE_OK="unsupported"
      echo "    [1/3] page cache eviction: SKIPPED (unsupported OS: $(uname -s))" >&2
    fi
  else
    COD_PURGE_OK="disabled"
    echo "    [1/3] page cache eviction: SKIPPED (INFLECT_BENCH_COLD_OF_DAY_SUDO=0)" >&2
  fi

  if [ "$COD_METAL" = "1" ] && [ "$(uname -s)" = "Darwin" ]; then
    DARWIN_CACHE_DIR="$(getconf DARWIN_USER_CACHE_DIR 2>/dev/null | sed 's:/$::')"
    METAL_CACHE_DIR="$DARWIN_CACHE_DIR/com.apple.metal"
    case "$METAL_CACHE_DIR" in
      /var/folders/*/C/com.apple.metal|/private/var/folders/*/C/com.apple.metal) : ;;
      *) METAL_CACHE_DIR="" ;;
    esac
    if [ -n "$METAL_CACHE_DIR" ] && [ -d "$METAL_CACHE_DIR" ]; then
      find "$METAL_CACHE_DIR" -maxdepth 1 -type d -name ".cold-of-day-backup-*" -mtime +7 -exec rm -rf {} + 2>/dev/null || true
      METAL_EVICTED=0
      BACKUP_TS="$(date +%s)"
      for sub in "$METAL_CACHE_DIR"/*; do
        [ -d "$sub" ] || continue
        base="$(basename "$sub")"
        case "$base" in
          .cold-of-day-backup-*) continue ;;
          [0-9]*) ;;
          *) continue ;;
        esac
        if find "$sub" -maxdepth 1 -type f -mtime -7 -print -quit 2>/dev/null | grep -q .; then
          backup="$METAL_CACHE_DIR/.cold-of-day-backup-$BACKUP_TS-$base"
          if mv "$sub" "$backup" 2>/dev/null; then
            METAL_EVICTED=$((METAL_EVICTED + 1))
            echo "    [2/3] Metal cache: renamed $sub -> $(basename "$backup")" >&2
          fi
        fi
      done
      if [ "$METAL_EVICTED" -gt 0 ]; then
        COD_METAL_OK="yes($METAL_EVICTED)"
      else
        COD_METAL_OK="none-recent"
      fi
    else
      COD_METAL_OK="no-cache-dir"
    fi
  elif [ "$COD_METAL" != "1" ]; then
    COD_METAL_OK="disabled"
  else
    COD_METAL_OK="unsupported"
  fi

  DAWN_EVICTED=0
  for candidate in \
    "$HOME/Library/Caches/dawn" \
    "$HOME/Library/Caches/com.google.dawn" \
    "$HOME/.cache/dawn" \
    "$ROOT/web/.dawn-cache"
  do
    if [ -d "$candidate" ]; then
      if rm -rf "$candidate" 2>/dev/null; then
        DAWN_EVICTED=$((DAWN_EVICTED + 1))
        echo "    [3/3] Dawn BlobCache: removed $candidate" >&2
      fi
    fi
  done
  if [ "$DAWN_EVICTED" -gt 0 ]; then
    COD_DAWN_OK="yes($DAWN_EVICTED)"
  else
    COD_DAWN_OK="none-found"
  fi

  LOADAVG_AT_EVICT="$(uptime | sed -E 's/.*load averages?: //')"
  echo "    load-avg at eviction: $LOADAVG_AT_EVICT" >&2
  COD_NOTES="loadavg=$(echo "$LOADAVG_AT_EVICT" | awk '{print $1}')"
  echo >&2
fi

echo "=== Running wasi-nn-executorch-webgpu bench ($RUNS runs, bench_mode=$BENCH_MODE) ===" >&2
echo "    composed:      $COMPOSED" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    fixture dir:   $FIXTURE_DIR" >&2
echo >&2

LOG="$(mktemp -t "bench-wasi-nn-executorch-webgpu.log.XXXXXX")"

HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"

for i in $(seq 1 "$RUNS"); do
  echo "--- run $i/$RUNS ---" >&2
  ITER_LOG="$(mktemp -t "bench-wasi-nn-executorch-webgpu.iter.XXXXXX")"
  if ! node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
    echo "bench-wasi-nn-executorch-webgpu: iteration $i failed:" >&2
    tail -40 "$LOG.stderr" >&2
    exit 1
  fi
  if RUN_LINE="$(grep -m1 '^RUN:' "$ITER_LOG")"; then
    echo "  $RUN_LINE" >&2
    echo "ITER=$i $RUN_LINE" >> "$LOG"
  else
    echo "bench-wasi-nn-executorch-webgpu: iteration $i produced no RUN: line" >&2
    cat "$ITER_LOG" >&2
    exit 1
  fi
  rm -f "$ITER_LOG"
done

# Determine model tag from fixture presence — this drives the
# `model=<tag>` field on the BENCH: line so downstream aggregators can
# distinguish identity-fn (seam-alive gate) from MobileNetV2
# (bench-comparable to ORT).
if [ -f "$FIXTURE_DIR/mobilenetv2.pte" ]; then
  MODEL_TAG="mobilenetv2"
else
  MODEL_TAG="identity"
fi

BENCH_LINE="$(awk -v runs="$RUNS" -v harness_sha="$HARNESS_SHA" \
  -v bench_mode="$BENCH_MODE" -v cod_purge_ok="$COD_PURGE_OK" \
  -v cod_metal_ok="$COD_METAL_OK" -v cod_dawn_ok="$COD_DAWN_OK" \
  -v cod_notes="$COD_NOTES" -v model_tag="$MODEL_TAG" '
  /^ITER=[0-9]+ RUN:/ {
    iter = 0 + substr($1, 6)
    if (iter > max_iter) max_iter = iter
    for (i = 3; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")      { inference_ord[iter] = v + 0; inference[NR] = v + 0 }
      else if (k == "wall_ms")      { wall_ord[iter] = v + 0; wall[NR] = v + 0 }
      else if (k == "argmax")       argmax = v
      else if (k == "argmax_value") argmax_value = v
      else if (k == "samples")      samples = v
    }
  }
  END {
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
    } else { warm_inf_med = 0 }
    if (warm_m > 0) {
      if (warm_m % 2 == 1) warm_wall_med = warm_wall_arr[(warm_m + 1) / 2]; else warm_wall_med = (warm_wall_arr[warm_m / 2] + warm_wall_arr[warm_m / 2 + 1]) / 2.0
    } else { warm_wall_med = 0 }
    warm_low_conf = (warm_n < 3) ? "true" : "false"

    if (bench_mode == "cold-of-day") {
      cold_of_day_extra = sprintf(" bench_mode=cold-of-day cod_purge_ok=%s cod_metal_ok=%s cod_dawn_ok=%s %s", cod_purge_ok, cod_metal_ok, cod_dawn_ok, cod_notes)
    } else {
      cold_of_day_extra = sprintf(" bench_mode=%s", bench_mode)
    }
    printf "BENCH: provider=wasi-nn-executorch-webgpu model=%s runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f warm_inference_ms_median=%.1f cold_wall_ms=%.1f warm_wall_ms_median=%.1f warm_samples=%d warm_low_confidence=%s harness_sha=%s argmax=%s argmax_value=%s samples=%s%s\n", model_tag, runs, infMed, infMin, wallMed, wallMin, cold_inf, warm_inf_med, cold_wall, warm_wall_med, warm_n, warm_low_conf, harness_sha, argmax, argmax_value, samples, cold_of_day_extra
  }
' "$LOG")"

parse_field() {
  echo "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || echo "-"
}

echo >&2
echo "=== Summary ===" >&2
printf '%-30s %15s %15s %15s %15s %s\n' \
  "Provider" "inference_med" "inference_min" "wall_med" "wall_min" "argmax"
echo "----------------------------------------------------------------------------------------------------------------"
printf '%-30s %15s %15s %15s %15s %s\n' \
  "wasi-nn-executorch-webgpu" \
  "$(parse_field "$BENCH_LINE" inference_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" inference_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_median_ms) ms" \
  "$(parse_field "$BENCH_LINE" wall_min_ms) ms" \
  "$(parse_field "$BENCH_LINE" argmax)"
echo "  cold/warm:   cold_inference_ms=$(parse_field "$BENCH_LINE" cold_inference_ms)" \
  "warm_inference_ms_median=$(parse_field "$BENCH_LINE" warm_inference_ms_median)" \
  "(warm_samples=$(parse_field "$BENCH_LINE" warm_samples)" \
  "warm_low_confidence=$(parse_field "$BENCH_LINE" warm_low_confidence))"
echo "  harness_sha: $(parse_field "$BENCH_LINE" harness_sha)"
echo "  bench_mode:  $(parse_field "$BENCH_LINE" bench_mode)"
if [ "$BENCH_MODE" = "cold-of-day" ]; then
  echo "  cold-of-day: purge=$COD_PURGE_OK metal=$COD_METAL_OK dawn=$COD_DAWN_OK $COD_NOTES"
fi

echo
echo "$BENCH_LINE"
