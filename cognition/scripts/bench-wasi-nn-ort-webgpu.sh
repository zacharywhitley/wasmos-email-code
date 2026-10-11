#!/usr/bin/env bash
# Bench harness for the M17 wasi:nn-ORT satisfier — wasi-nn-ort-webgpu
# adopt-mode Node+JSPI lane.
#
# Runs the composed wasi:nn smoke artifact
# (`wasi-nn-ort-smoke.runtime.wasm` — the smoke CONSUMER wac-plugged
# onto cognition's wasi-nn-ort PROVIDER stack) through Node+JSPI's
# runtime-guest + a Node-side WebGPU provider, times N iterations,
# and emits a `BENCH:` summary line in the same shape
# `scripts/bench-wasi-nn-tvm-webgpu.sh` consumes.
#
# Cross-reference: `docs/thirty-second-gap-investigation.md` §10.7.1
# (blockers this script closes) and §10.7 (why the ORT lane bench is
# where PC-* per-crossing mitigations have the most leverage).
#
# ## What this benches
#
# The wasi-nn-ort-mobilenet-smoke consumer drives the satisfier with
# MobileNetV2 model bytes + a deterministic-ramp input, both read
# from a WASI preopen. Single-graph, single-compute path (no
# encoder+decoder loop) — the resulting numbers are the wasi:nn-ORT
# adapter's per-`compute` overhead + one MobileNetV2 pass on WebGPU.
#
# Argmax=470 is asserted by the driver on every run; a divergence
# means the ORT EP or the upstream fixture diverged and the bench
# number is invalid.
#
# ## One-shot per subprocess
#
# Same discipline as bench-wasi-nn-tvm-webgpu.sh — the composed ORT
# stack keeps a live GPU device handle after `graph::load` and a
# subprocess-per-iteration model gives clean cold-start numbers. Each
# bench iteration is its own node subprocess; this script aggregates
# the RUN: lines into medians.
#
# ## Usage
#
#   scripts/bench-wasi-nn-ort-webgpu.sh               # 5 runs, warm mode
#   INFLECT_BENCH_RUNS=3 scripts/bench-wasi-nn-ort-webgpu.sh
#   INFLECT_BENCH_COLD_OF_DAY=1 scripts/bench-wasi-nn-ort-webgpu.sh
#     # ^ evict OS page cache (needs `sudo -v` first) + Apple Metal
#     #   shader cache before iter 1 for a reproducible cold-of-day
#     #   baseline. See the "Cold-of-day pre-flight" block below for
#     #   the eviction discipline + degrade-if-not-privileged behavior.
#
# ## Prerequisites (script SKIPs if any absent)
#
#   - Node 22+ for JSPI (Node 26 default; Node 22 needs
#     `--experimental-wasm-jspi`).
#   - `web/public/runtime/wasi-nn-ort-smoke.runtime.wasm` — the composed
#     smoke artifact produced by `scripts/compose-wasi-nn-ort-smoke.sh`.
#   - `web/public/runtime/wasmcm_runtime_guest.wasm` (from
#     `npm run runtime:copy-assets`).
#   - Fixtures at `$ORT_WASM_ROOT/tests/fixtures/mobilenetv2.{ort,sample.bin}`
#     (default `$ORT_WASM_ROOT=~/git/onnxruntime-wasm`).
#   - `webgpu` npm package installed under `web/node_modules`.

set -euo pipefail

# 5 runs by default so the cold/warm split reported on the BENCH: line
# has at least 4 warm samples for a meaningful median. Earlier default
# was 3 (matched the "3-run median methodology" mandate for the M17.11
# single-median bench), which leaves only 2 warm samples and trips the
# warm_low_confidence=true flag in the aggregator. INFLECT_BENCH_RUNS
# is honored unchanged; drop to 3 to reproduce older BENCH: rows.
RUNS="${INFLECT_BENCH_RUNS:-10}"

# Warm-vs-cold discipline default (2026-08-25): when the aggregator
# runs this leg, we want the WARM-STEADY number to reach the
# aggregator's row (not the cold-mixed subprocess-per-iter number).
# The MobilenetGraphCache pattern landed in the smoke crate (commit
# 14f5a79); the driver's inner-runs loop lets it warm up. Historical
# fresh-subprocess-per-iter mode stays reachable via
# `INFLECT_BENCH_INNER_MODE=0` for anyone measuring per-subprocess
# cold-start cost. Symmetric with the tvm-wasi-nn-mobilenet bench
# refactor in commit `0f1d0c6`.
if [ -z "${INFLECT_INNER_RUNS:-}" ] \
   && [ "${INFLECT_BENCH_INNER_MODE:-1}" -eq 1 ] \
   && [ "$RUNS" -ge 2 ]; then
  export INFLECT_INNER_RUNS=$((RUNS + 1))
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PUBLIC_RUNTIME="$ROOT/web/public/runtime"
COMPOSED="$PUBLIC_RUNTIME/${WASI_NN_ORT_COMPOSED_NAME:-wasi-nn-ort-smoke.runtime.wasm}"
RUNTIME_GUEST="$PUBLIC_RUNTIME/wasmcm_runtime_guest.wasm"
BENCH_DRIVER="$ROOT/web/test/bench-runtime-wasi-nn-ort-webgpu.mjs"

ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
FIXTURE_DIR="$ORT_WASM_ROOT/tests/fixtures"

skip() {
  echo "SKIP bench-wasi-nn-ort-webgpu: $1" >&2
  echo "     see docs/thirty-second-gap-investigation.md §10.7.1 for the M17.11 bench scope" >&2
  echo "     and scripts/compose-wasi-nn-ort-smoke.sh for how to build the composed artifact." >&2
  exit 0
}

# Preflight.
[ -f "$BENCH_DRIVER" ] || skip "bench driver missing: $BENCH_DRIVER"
[ -f "$COMPOSED" ] || skip "composed artifact missing: $COMPOSED (run scripts/compose-wasi-nn-ort-smoke.sh)"
[ -f "$RUNTIME_GUEST" ] || skip "runtime-guest missing: $RUNTIME_GUEST (run npm run runtime:copy-assets)"
MODEL_NAME="${WASI_NN_ORT_MODEL:-mobilenetv2}"
[ -f "$FIXTURE_DIR/${MODEL_NAME}.ort" ] || skip "$MODEL_NAME fixture missing: $FIXTURE_DIR/${MODEL_NAME}.ort (set ORT_WASM_ROOT / WASI_NN_ORT_MODEL)"
[ -f "$FIXTURE_DIR/${MODEL_NAME}_sample.bin" ] || skip "$MODEL_NAME input fixture missing: $FIXTURE_DIR/${MODEL_NAME}_sample.bin"

# Stale-variant guard — same discipline as the TVM sibling bench.
# `cargo component build -p wasi-nn-ort-mobilenet-smoke` regenerates
# `wasi_nn_ort_mobilenet_smoke.wasm` in place; compose-wasi-nn-ort-smoke.sh
# stamps a src-sha next to it. Refuse to bench if the stamp doesn't
# match the current crate source (failing FAST + LOUD beats emitting
# a plausible-looking BENCH: line against yesterday's binary).
SMOKE_WASM="$ROOT/target/wasm32-wasip1/release/wasi_nn_ort_mobilenet_smoke.wasm"
SMOKE_STAMP="$SMOKE_WASM.srcsha"
SRC_SHA_HELPER="$ROOT/crates/wasi-nn-ort-mobilenet-smoke/scripts/compute-src-sha.sh"
if [ -f "$SRC_SHA_HELPER" ] && [ -f "$SMOKE_WASM" ]; then
    CURRENT_SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    if [ ! -f "$SMOKE_STAMP" ]; then
        echo "bench-wasi-nn-ort-webgpu: smoke is unstamped — $SMOKE_STAMP missing." >&2
        echo "     rebuild + recompose it with:" >&2
        echo "         bash scripts/compose-wasi-nn-ort-smoke.sh" >&2
        exit 1
    fi
    STAMPED_SRC_SHA="$(cat "$SMOKE_STAMP" | tr -d '[:space:]')"
    if [ "$CURRENT_SRC_SHA" != "$STAMPED_SRC_SHA" ]; then
        echo "bench-wasi-nn-ort-webgpu: smoke is STALE." >&2
        echo "     $SMOKE_WASM was built from crate src-sha $STAMPED_SRC_SHA" >&2
        echo "     current wasi-nn-ort-mobilenet-smoke src-sha is $CURRENT_SRC_SHA" >&2
        echo "     rebuild + recompose it with:" >&2
        echo "         bash scripts/compose-wasi-nn-ort-smoke.sh" >&2
        exit 1
    fi
    # Secondary check: composed smoke artifact should not be older than
    # the smoke wasm. mtime-based (cheap); catches the case where the
    # smoke was rebuilt but compose-wasi-nn-ort-smoke.sh wasn't rerun,
    # OR the case where the sibling `bench-wasi-nn-ort-xnnpack.sh` ran
    # and left the shared `inflect.composed.wasi-nn-ort-webgpu.wasm`
    # intermediate wrapped around the xnnpack-variant provider wasm
    # (matching the auto-recompose gate that sibling bench script uses).
    if [ "$COMPOSED" -ot "$SMOKE_WASM" ] || [ "${INFLECT_FORCE_RECOMPOSE:-0}" = "1" ]; then
        echo "==> [webgpu] auto-recompose adopt artifact (composed stale or forced)" >&2
        bash "$ROOT/scripts/compose-runtime.sh" --provider=wasi-nn-ort-webgpu >/dev/null
        bash "$ROOT/scripts/compose-wasi-nn-ort-smoke.sh" >/dev/null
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

# ---- Cold-of-day pre-flight (opt-in via INFLECT_BENCH_COLD_OF_DAY=1) ----
#
# The dual cold/warm split emitted since #283 (`0eed7d4`) reports iter 1
# as "cold", but that "cold" only means cold-per-subprocess — the OS
# page cache still holds the 14 MB `.ort` model and (crucially) the
# Apple Metal shader binary cache at
#   $(getconf DARWIN_USER_CACHE_DIR)com.apple.metal/*/libraries*.data
# persists across subprocesses AND across bench script invocations,
# feeding cached MSL→binary for every WGSL pipeline the bench compiles.
# That's why the current warm/cold split in the bench shows ~2.6 s cold
# vs ~1.9 s warm — a 700 ms delta that mostly reflects V8 wasm compile
# and cold library-load timing, NOT the ~28 s of WGSL/Metal compilation
# the pre-mitigation baseline in `docs/ort-104s-bench-investigation.md`
# attributed to the first-of-day session.run.
#
# When INFLECT_BENCH_COLD_OF_DAY=1 the pre-flight below evicts the
# caches that survive across subprocesses so iter 1 measures a
# reproducible cold-of-day state without a full system reboot:
#
#   1. OS filesystem page cache (macOS `sudo purge`, Linux
#      `echo 3 > /proc/sys/vm/drop_caches`) — evicts the 14 MB `.ort`
#      model + 588 KB input.bin from RAM. Requires root; degrades to a
#      warning + partial-cold if not privileged.
#   2. Apple Metal shader binary cache subdirectories that were
#      recently written (mtime within the last 7 days). Renamed to a
#      timestamped `.cold-of-day-backup-<ts>` sibling so other apps'
#      shader cache is preserved (they'll repopulate on demand) — the
#      backups are NOT auto-restored because the bench naturally
#      repopulates a fresh cache; the backups are pruned on next
#      invocation to bound disk usage.
#   3. Dawn's own BlobCache directory if the `webgpu` npm package is
#      wired to one. As of 2026-08-11 the npm wrapper does NOT pass a
#      cache dir (`web/node_modules/webgpu/index.js` calls create()
#      with no descriptor) so this is a no-op today, but the pre-flight
#      probes for future-proofing.
#
# Env vars:
#   INFLECT_BENCH_COLD_OF_DAY=1  — enable the pre-flight
#   INFLECT_BENCH_COLD_OF_DAY_METAL=0  — opt OUT of Metal cache eviction
#                                        (defaults to 1 when cold-of-day
#                                        is set; set to 0 to preserve
#                                        the system-wide Metal cache and
#                                        do OS-page-cache eviction only)
#   INFLECT_BENCH_COLD_OF_DAY_SUDO=0   — opt OUT of `sudo purge`
#                                        (defaults to 1)
#
# Everything is best-effort: any single step that fails is logged and
# skipped so the bench still produces a BENCH: line. The exact eviction
# status is stamped onto the BENCH: line as `bench_mode`,
# `cod_purge_ok`, `cod_metal_ok`, `cod_dawn_ok` so downstream consumers
# can distinguish full cold-of-day from partial-cold measurements.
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

  # (1) OS page cache eviction.
  if [ "$COD_SUDO" = "1" ]; then
    if [ "$(uname -s)" = "Darwin" ]; then
      if command -v purge >/dev/null 2>&1; then
        # `sudo -n` = non-interactive. If NOPASSWD isn't configured we
        # degrade gracefully rather than blocking on a password prompt.
        if sudo -n purge 2>/dev/null; then
          COD_PURGE_OK="yes"
          echo "    [1/3] sudo purge: evicted OS page cache" >&2
        else
          COD_PURGE_OK="no-sudo"
          echo "    [1/3] sudo purge: FAILED (sudo requires password)" >&2
          echo "          run 'sudo -v' first, or set INFLECT_BENCH_COLD_OF_DAY_SUDO=0" >&2
          echo "          proceeding with partial-cold (Metal cache eviction only)" >&2
        fi
      else
        COD_PURGE_OK="no-purge-cmd"
        echo "    [1/3] sudo purge: SKIPPED (macOS purge command missing)" >&2
      fi
    elif [ "$(uname -s)" = "Linux" ] && [ -w /proc/sys/vm/drop_caches ]; then
      # No sudo needed if the file is writable; else fall through.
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

  # (2) Apple Metal shader binary cache eviction. Structure on macOS:
  #   $(getconf DARWIN_USER_CACHE_DIR)com.apple.metal/<family_id>/libraries*.{data,list}
  # <family_id> is a per-GPU-family/driver-version subdirectory. We move
  # aside only subdirectories whose contents were written recently
  # (mtime within 7 days) — that's the one dawn.node has been using.
  # Older ones are left alone to preserve other apps' shader caches.
  if [ "$COD_METAL" = "1" ] && [ "$(uname -s)" = "Darwin" ]; then
    DARWIN_CACHE_DIR="$(getconf DARWIN_USER_CACHE_DIR 2>/dev/null | sed 's:/$::')"
    METAL_CACHE_DIR="$DARWIN_CACHE_DIR/com.apple.metal"
    # Guardrail: refuse to touch anything outside DARWIN_USER_CACHE_DIR.
    case "$METAL_CACHE_DIR" in
      /var/folders/*/C/com.apple.metal|/private/var/folders/*/C/com.apple.metal)
        : # OK
        ;;
      *)
        METAL_CACHE_DIR=""
        ;;
    esac
    if [ -n "$METAL_CACHE_DIR" ] && [ -d "$METAL_CACHE_DIR" ]; then
      # Clean out any stale .cold-of-day-backup-* siblings older than 7
      # days so repeated cold-of-day runs don't accumulate on disk.
      find "$METAL_CACHE_DIR" -maxdepth 1 -type d -name ".cold-of-day-backup-*" -mtime +7 -exec rm -rf {} + 2>/dev/null || true
      METAL_EVICTED=0
      BACKUP_TS="$(date +%s)"
      # Iterate GPU-family subdirs. Skip ones that don't look like the
      # expected family_id shape (digits + optional _digits suffix).
      for sub in "$METAL_CACHE_DIR"/*; do
        [ -d "$sub" ] || continue
        base="$(basename "$sub")"
        case "$base" in
          .cold-of-day-backup-*) continue ;;
          [0-9]*) ;;
          *) continue ;;
        esac
        # Recent-mtime test: any file inside modified in the last 7 days?
        if find "$sub" -maxdepth 1 -type f -mtime -7 -print -quit 2>/dev/null | grep -q .; then
          backup="$METAL_CACHE_DIR/.cold-of-day-backup-$BACKUP_TS-$base"
          if mv "$sub" "$backup" 2>/dev/null; then
            METAL_EVICTED=$((METAL_EVICTED + 1))
            echo "    [2/3] Metal cache: renamed $sub -> $(basename "$backup")" >&2
          else
            echo "    [2/3] Metal cache: WARN failed to rename $sub (in use?)" >&2
          fi
        fi
      done
      if [ "$METAL_EVICTED" -gt 0 ]; then
        COD_METAL_OK="yes($METAL_EVICTED)"
      else
        COD_METAL_OK="none-recent"
        echo "    [2/3] Metal cache: no recently-written subdirectories to evict" >&2
      fi
    else
      COD_METAL_OK="no-cache-dir"
      echo "    [2/3] Metal cache: SKIPPED (path missing: $METAL_CACHE_DIR)" >&2
    fi
  elif [ "$COD_METAL" != "1" ]; then
    COD_METAL_OK="disabled"
    echo "    [2/3] Metal cache: SKIPPED (INFLECT_BENCH_COLD_OF_DAY_METAL=0)" >&2
  else
    COD_METAL_OK="unsupported"
    echo "    [2/3] Metal cache: SKIPPED (non-macOS platform)" >&2
  fi

  # (3) Dawn BlobCache — only relevant if the JS wrapper wired one up.
  # As of 2026-08-11 `web/node_modules/webgpu/index.js` does not pass a
  # cache dir. Probe common locations anyway for future-proofing.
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
    echo "    [3/3] Dawn BlobCache: no persistent cache directory found (expected — npm webgpu doesn't wire one)" >&2
  fi

  # Record the load average at eviction time — cold-of-day is only
  # comparable across runs at similar load, per the load-avg discipline
  # in docs/perf-mitigation-plan.md §"Current baselines".
  LOADAVG_AT_EVICT="$(uptime | sed -E 's/.*load averages?: //')"
  echo "    load-avg at eviction: $LOADAVG_AT_EVICT" >&2
  COD_NOTES="loadavg=$(echo "$LOADAVG_AT_EVICT" | awk '{print $1}')"
  echo >&2
fi

echo "=== Running wasi-nn-ort-webgpu bench ($RUNS runs, bench_mode=$BENCH_MODE) ===" >&2
echo "    composed:      $COMPOSED" >&2
echo "    runtime-guest: $RUNTIME_GUEST" >&2
echo "    fixture dir:   $FIXTURE_DIR" >&2
echo >&2

LOG="$(mktemp -t "bench-wasi-nn-ort-webgpu.log.XXXXXX")"

# Harness identity — pinned into the BENCH: line so future comparisons
# can distinguish code drift (bench aggregator / driver / satisfier
# rebuilt) from warm-state drift (same code, different iteration order
# or system state). Prefer a short git rev; fall back to "unknown"
# under a tarball checkout.
HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"

# Two modes:
#
#   Default (fresh subprocess per iteration):
#     Preserves historical behavior — each iteration reboots the
#     runtime-guest + composed component. Cold-inclusive numbers per
#     RUN: line. The awk aggregator distinguishes iter=1 (cold) from
#     iter>=2 (warm) — though "warm" here still pays subprocess boot.
#
#   INFLECT_INNER_RUNS mode (set INFLECT_INNER_RUNS=<N> in env):
#     Spawn ONE subprocess with INFLECT_INNER_RUNS=<N> passed through.
#     The .mjs driver (post-commit 744cf91) loops tester#run <N> times
#     against the ALREADY-BOOTED runtime-guest, so iterations 2+ hit
#     the smoke's MobilenetGraphCache (~3.3x warm speedup vs cold).
#     Emit ITER=<i> prefixes so the existing awk pass still works.
#
#     Use this when comparing steady-state cost across runtimes —
#     the ORT smoke cache lands in commit 14f5a79 but only surfaces
#     when loops share a runtime-guest lifecycle.
if [ -n "${INFLECT_INNER_RUNS:-}" ] && [ "$INFLECT_INNER_RUNS" -gt 1 ]; then
  echo "--- inner-runs mode: 1 cold + $((INFLECT_INNER_RUNS - 1)) warm in one subprocess ---" >&2
  ITER_LOG="$(mktemp -t "bench-wasi-nn-ort-webgpu.iter.XXXXXX")"
  if ! INFLECT_INNER_RUNS="$INFLECT_INNER_RUNS" \
       node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
    echo "bench-wasi-nn-ort-webgpu: inner-runs subprocess failed:" >&2
    tail -40 "$LOG.stderr" >&2
    exit 1
  fi
  # Per-iteration RUN: lines emitted by the .mjs — prefix each with
  # ITER=<i> so the awk pass sees the same shape as the fresh-per-
  # subprocess mode.
  i=0
  while IFS= read -r line; do
    i=$((i + 1))
    echo "  $line" >&2
    echo "ITER=$i $line" >> "$LOG"
  done < <(grep '^RUN:' "$ITER_LOG")
  if [ "$i" -eq 0 ]; then
    echo "bench-wasi-nn-ort-webgpu: inner-runs subprocess produced no RUN: line" >&2
    cat "$ITER_LOG" >&2
    exit 1
  fi
  rm -f "$ITER_LOG"
  # Overwrite RUNS so downstream reporting reflects actual iteration
  # count that fed the aggregator.
  RUNS="$i"
else
  for i in $(seq 1 "$RUNS"); do
    echo "--- run $i/$RUNS ---" >&2
    ITER_LOG="$(mktemp -t "bench-wasi-nn-ort-webgpu.iter.XXXXXX")"
    if ! node "${NODE_FLAGS[@]}" "$BENCH_DRIVER" > "$ITER_LOG" 2>>"$LOG.stderr"; then
      echo "bench-wasi-nn-ort-webgpu: iteration $i failed:" >&2
      tail -40 "$LOG.stderr" >&2
      exit 1
    fi
    # Prefix each RUN: line with the iteration number so the awk
    # aggregator can pick out cold (iter=1) from warm (iter>=2)
    # reliably. The awk pass strips the prefix before parsing k=v.
    if RUN_LINE="$(grep -m1 '^RUN:' "$ITER_LOG")"; then
      echo "  $RUN_LINE" >&2
      echo "ITER=$i $RUN_LINE" >> "$LOG"
    else
      echo "bench-wasi-nn-ort-webgpu: iteration $i produced no RUN: line" >&2
      cat "$ITER_LOG" >&2
      exit 1
    fi
    # Surface the .mjs harness's PROFILE: summary if it emitted one
    # (only when ORT_PROFILE_PREFIX is set + the /scratch mount is
    # writable + patch 0012 landed the profile-JSON write). Not
    # forwarded through the awk aggregator — it's a diagnostic line
    # that stands on its own (per-EP node-event counts).
    if PROF_LINE="$(grep -m1 '^PROFILE:' "$ITER_LOG")"; then
      echo "  $PROF_LINE" >&2
      echo "$PROF_LINE" >> "$LOG"
    fi
    rm -f "$ITER_LOG"
  done
fi

BENCH_LINE="$(awk -v runs="$RUNS" -v harness_sha="$HARNESS_SHA" \
  -v bench_mode="$BENCH_MODE" -v cod_purge_ok="$COD_PURGE_OK" \
  -v cod_metal_ok="$COD_METAL_OK" -v cod_dawn_ok="$COD_DAWN_OK" \
  -v cod_notes="$COD_NOTES" \
  -v provider_tag="${WASI_NN_ORT_PROVIDER_TAG:-wasi-nn-ort-webgpu}" \
  -v model_name="$MODEL_NAME" '
  # Every RUN: line has been prefixed with ITER=<n> by the outer
  # for-loop; use that as the ordered key so cold (iter=1) can be split
  # from warm (iter>=2) even though awk `for (idx in ...)` order is
  # implementation-defined.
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
      else if (k == "ep_name")      ep_name = v
      else if (k == "ep_registered") ep_registered = v
    }
  }
  END {
    # Legacy median / min over ALL iterations — kept verbatim for
    # backward compat with any dashboard / doc that already parses the
    # inference_median_ms + inference_min_ms fields.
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

    # New cold/warm split. cold = iter 1 (first subprocess: cold OS
    # page cache + cold GPU driver library + cold WGSL compile);
    # warm_median = median(iter 2..N) — steady-state per-subprocess
    # cost. When RUNS<3 the warm sample size is small; flag with
    # warm_low_confidence=true so downstream consumers can weight it.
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

    # cold_of_day_extra is either the empty string (warm-mode bench) or
    # a bracketed suffix that carries the pre-flight status. Keeping the
    # main BENCH: shape identical for warm-mode preserves downstream
    # parsers; the extra fields only appear when bench_mode=cold-of-day.
    if (bench_mode == "cold-of-day") {
      cold_of_day_extra = sprintf(" bench_mode=cold-of-day cod_purge_ok=%s cod_metal_ok=%s cod_dawn_ok=%s %s", cod_purge_ok, cod_metal_ok, cod_dawn_ok, cod_notes)
    } else {
      cold_of_day_extra = sprintf(" bench_mode=%s", bench_mode)
    }
    ep_extra = ""
    if (ep_name != "" || ep_registered != "") {
      ep_extra = sprintf(" ep_name=%s ep_registered=%s",
                         (ep_name == "" ? "?" : ep_name),
                         (ep_registered == "" ? "?" : ep_registered))
    }
    printf "BENCH: provider=%s model=%s runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f warm_inference_ms_median=%.1f cold_wall_ms=%.1f warm_wall_ms_median=%.1f warm_samples=%d warm_low_confidence=%s harness_sha=%s argmax=%s argmax_value=%s samples=%s%s%s\n", provider_tag, model_name, runs, infMed, infMin, wallMed, wallMin, cold_inf, warm_inf_med, cold_wall, warm_wall_med, warm_n, warm_low_conf, harness_sha, argmax, argmax_value, samples, cold_of_day_extra, ep_extra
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
  "${WASI_NN_ORT_PROVIDER_TAG:-wasi-nn-ort-webgpu}" \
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

# EP-registration assertion. Opt-in via INFLECT_ORT_ASSERT_EP. When
# set, the BENCH: line MUST carry `ep_name=<value> ep_registered=true`;
# otherwise the bench exits non-zero. Catches the "wasi-rs drift
# broke fs-write routing so status file never landed" silent-poison
# mode — same class as the runtime-guest drift the pre-push hook
# already gates on.
#
# The `bench-wasi-nn-ort-xnnpack.sh` wrapper sets this to `xnnpack`;
# CI or a nightly run can gate on the same for the webgpu row by
# setting `INFLECT_ORT_ASSERT_EP=browser-webgpu`.
if [ -n "${INFLECT_ORT_ASSERT_EP:-}" ]; then
  ACTUAL_EP="$(parse_field "$BENCH_LINE" ep_name)"
  ACTUAL_REGISTERED="$(parse_field "$BENCH_LINE" ep_registered)"
  if [ "$ACTUAL_EP" != "$INFLECT_ORT_ASSERT_EP" ] || [ "$ACTUAL_REGISTERED" != "true" ]; then
    echo "bench-wasi-nn-ort: EP-assert FAIL — expected ep_name=$INFLECT_ORT_ASSERT_EP ep_registered=true, got ep_name=$ACTUAL_EP ep_registered=$ACTUAL_REGISTERED" >&2
    echo "  likely causes:" >&2
    echo "    (a) wasi-rs dist drift — run: bash scripts/build-pinned-wasi-rs.sh" >&2
    echo "    (b) runtime-guest drift — run: bash scripts/build-pinned-runtime-guest.sh" >&2
    echo "    (c) ORT-wasm binary lacks the /scratch/ort-status.txt write path — rebuild ORT-wasm" >&2
    echo "  see: docs/bench-ort-adopt-howto.md 'Guest telemetry channel (/scratch/*)'" >&2
    exit 1
  fi
fi
