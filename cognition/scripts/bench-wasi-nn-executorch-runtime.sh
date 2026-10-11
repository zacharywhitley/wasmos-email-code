#!/usr/bin/env bash
# Bench harness for the wasi-nn ExecuTorch ADOPT lane — runs the
# wasm+wasmtime composed smoke through `wasi-nn-native-host` (the
# wasmtime host binary at `crates/wasi-nn-native-host/`), on the
# CPU (xnnpack) leg AND the GPU (CoreML) leg back-to-back. Emits one
# `BENCH:` line per leg.
#
# Mirrors `scripts/bench-wasi-nn-executorch-cpu.sh --mode=native-rust`
# line shape for BENCH: comparability — the ONLY delta between the
# two harnesses is the middleware being measured. Both go through
# the same `executorch` crate (0.12.0) and the same static-linked
# ExecuTorch C++ 1.4.0 runtime; the adopt lane adds the wasm module
# instantiation + wasi:nn plumbing + host:executorch-runtime bridge.
#
# ── Positioning vs. sibling harnesses ────────────────────────────────
#
# * `scripts/bench-wasi-nn-executorch-cpu.sh --mode=native-rust`
#   — direct native rust: fastest path, no wasm; the parity target.
#
# * THIS script (`bench-wasi-nn-executorch-runtime.sh`)
#   — wasm+wasmtime composed lane: same underlying ExecuTorch calls,
#   plus one wasm instantiate + one wasi:nn::graph::load + init +
#   compute round-trip per iteration. The overhead ceiling for
#   putting ExecuTorch inference behind a wasi:nn seam.
#
# * `scripts/bench-wasi-nn-executorch-webgpu.sh` (DORMANT)
#   — reserved for the v0.2+ ExecuTorch-in-wasm + browser:webgpu
#   story. Different composition (no native host). Still dormant.
#
# ── Leg selection ───────────────────────────────────────────────────
#
# By default runs both `cpu` (mobilenet_v2.pte, xnnpack partitioning)
# and `gpu` (mobilenet_v2_coreml.pte, CoreML partitioning). Restrict
# with `--legs=cpu` or `--legs=gpu` (comma-separated). Both legs
# invoke the same wasi-nn-native-host binary — the .pte file's
# baked-in partitioning selects the backend; the --delegate flag we
# pass is a hint.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
LEGS="cpu,gpu"
# v0.3 graph-handle retention: `--warm` runs all N iters inside ONE
# host subprocess so the `SessionCache` populated on iter 1 is hit
# by iter 2..N (see wasi-nn-native-host/src/native.rs::HostState
# ::session_cache + executorch_runtime_native::SessionCache). The
# cold/warm split in the aggregated BENCH: line then reflects the
# actual cold-vs-cached load cost the retention path targets.
#
# Default (no --warm) preserves the v0.2 subprocess-per-iter shape —
# every iter is a fresh process, so the cache never sees an iter 2+
# and cold_inference_ms == warm_inference_ms_median within noise.
# Use --warm to measure retention specifically; use no-flag for
# cold/subprocess baseline comparability with the v0.2 numbers.
WARM_SINGLE_PROC="false"

for arg in "$@"; do
    case "$arg" in
        --runs=*)    RUNS="${arg#*=}" ;;
        --legs=*)    LEGS="${arg#*=}" ;;
        --warm)      WARM_SINGLE_PROC="true" ;;
        *) echo "unknown arg: $arg (expected --runs=<N>, --legs=cpu[,gpu], --warm)" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
FIXTURE_DIR="$COGNITION_MODELS_DIR/mobilenet-v2-executorch"

COMPOSED_WASM="$ROOT/target/wasm32-wasip1/release/inflect.composed.wasi-nn-executorch-native.wasm"
SMOKE_WASM="$ROOT/target/wasm32-wasip1/release/wasi_nn_executorch_mobilenet_smoke.wasm"
HOST_BIN="$ROOT/target/release/wasi-nn-native-host"

if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    cat >&2 <<'EOF'

bench-wasi-nn-executorch-runtime: EXECUTORCH_RS_EXECUTORCH_LIB_DIR is
not set. Point at your ExecuTorch cmake-out root (contains
libexecutorch.a at its root + backends/xnnpack/libxnnpack_backend.a
and backends/apple/coreml/libcoremldelegate.a under it).

Typical pip-install path (once install_executorch.sh has run):

    export EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$HOME/git/executorch/pip-out/temp.macosx-*/cmake-out"

See `scripts/bench-wasi-nn-executorch-cpu.sh` for the manual cmake
install recipe if you want a stable path outside of pip-out.

EOF
    exit 1
fi

# ── Ensure the composed artifact + host binary are built ─────────────
#
# The compose recipe rebuilds the wasm bits + emits the src-sha stamp;
# the cargo build brings the host binary up to date. Both are cheap
# when nothing has changed.
echo "==> bash scripts/compose-wasi-nn-executorch-cpu.sh"
bash "$ROOT/scripts/compose-wasi-nn-executorch-cpu.sh" >&2 || {
    echo "bench-wasi-nn-executorch-runtime: compose failed" >&2
    exit 1
}

echo "==> scripts/native-build.sh build --release -p wasi-nn-native-host"
NATIVE_BUILD_QUIET=1 ./scripts/native-build.sh build --release -p wasi-nn-native-host >&2 || {
    echo "bench-wasi-nn-executorch-runtime: host binary build failed" >&2
    exit 1
}

if [ ! -x "$HOST_BIN" ]; then
    echo "bench-wasi-nn-executorch-runtime: host binary missing: $HOST_BIN" >&2
    exit 1
fi
if [ ! -f "$COMPOSED_WASM" ]; then
    echo "bench-wasi-nn-executorch-runtime: composed wasm missing: $COMPOSED_WASM" >&2
    exit 1
fi

# ── Stale-variant guard on the composed wasm ─────────────────────────
#
# Same discipline as bench-wasi-nn-ort-webgpu.sh — the smoke wasm has
# a `.srcsha` file written by compose-wasi-nn-executorch-cpu.sh; the
# awk aggregator's `harness_sha` is separate from that (git HEAD).
# The compose step above should keep the stamp fresh, but if a caller
# manually deletes the stamp we surface it here rather than benching
# stale code.
SRC_SHA_HELPER="$ROOT/crates/wasi-nn-executorch-mobilenet-smoke/scripts/compute-src-sha.sh"
if [ -x "$SRC_SHA_HELPER" ] && [ -f "$SMOKE_WASM.srcsha" ]; then
    CURRENT_SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    STAMPED_SRC_SHA="$(cat "$SMOKE_WASM.srcsha" | tr -d '[:space:]')"
    if [ "$CURRENT_SRC_SHA" != "$STAMPED_SRC_SHA" ]; then
        echo "bench-wasi-nn-executorch-runtime: smoke wasm is STALE." >&2
        echo "    stamped=$STAMPED_SRC_SHA current=$CURRENT_SRC_SHA" >&2
        echo "    re-run scripts/compose-wasi-nn-executorch-cpu.sh" >&2
        exit 1
    fi
fi

HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"

# ── Leg dispatch ────────────────────────────────────────────────────
run_leg() {
    local leg="$1"
    local fixture=""
    local delegate=""
    case "$leg" in
        cpu) fixture="$FIXTURE_DIR/mobilenet_v2.pte";        delegate="cpu" ;;
        gpu) fixture="$FIXTURE_DIR/mobilenet_v2_coreml.pte"; delegate="gpu" ;;
        *) echo "unknown leg: $leg (expected cpu, gpu)" >&2; return 2 ;;
    esac

    if [ ! -f "$fixture" ]; then
        cat >&2 <<EOF

bench-wasi-nn-executorch-runtime: fixture missing for leg=$leg — $fixture

Regenerate under the ExecuTorch venv:
    cd ~/git/executorch
    source .venv/bin/activate
    python scripts/export_mobilenet_v2.py          # cpu leg
    python scripts/export_mobilenet_v2_coreml.py   # gpu leg
Then copy the .pte files into $FIXTURE_DIR/.
EOF
        return 1
    fi

    local input_bin="$FIXTURE_DIR/mobilenet_v2_sample.bin"
    if [ ! -f "$input_bin" ]; then
        cat >&2 <<EOF

bench-wasi-nn-executorch-runtime: input fixture missing — $input_bin

Regenerate with (deterministic periodic ramp, matches
crates/executorch-bench-native/src/main.rs::input_data):

    python3 -c '
import struct
nelem = 1*3*224*224
data = bytearray()
for j in range(nelem):
    data += struct.pack("<f", 0.5 + 0.25 * (j % 4))
with open("$input_bin", "wb") as f:
    f.write(data)
'
EOF
        return 1
    fi

    echo "==> leg=$leg fixture=$(basename "$fixture") runs=$RUNS" >&2

    local log
    log="$(mktemp -t "bench-wasi-nn-executorch-runtime.$leg.log.XXXXXX")"

    # Optional wasmtime code-cache passthrough. When
    # EXECUTORCH_NATIVE_HOST_CACHE_DIR is set, wasi-nn-native-host
    # wires the wasmtime code cache and Component::from_file becomes a
    # fast deserialize on iter>=2 (see docs/perf-mitigation-plan.md
    # entry on Component::from_file cold-start). Iter 1 still pays the
    # cold parse+compile+serialize (~613 ms on 15 MB ORT wasm) so the
    # cold/warm split remains meaningful, but the per-subprocess cost
    # for iter 2..N drops from ~613 ms to ~40-50 ms. Unset = cache
    # disabled (byte-identical to the pre-mitigation harness). Set the
    # env before invoking this script:
    #
    #   EXECUTORCH_NATIVE_HOST_CACHE_DIR=$(mktemp -d) \
    #     scripts/bench-wasi-nn-executorch-runtime.sh
    #
    # or `EXECUTORCH_NATIVE_HOST_CACHE_DIR=default` for wasmtime's
    # project-dirs default (~/Library/Caches/... on macOS,
    # ~/.cache/... on Linux).
    local -a HOST_EXTRA_ARGS=()
    if [ -n "${EXECUTORCH_NATIVE_HOST_CACHE_DIR:-}" ]; then
        HOST_EXTRA_ARGS+=(--cache-dir "$EXECUTORCH_NATIVE_HOST_CACHE_DIR")
        echo "    (cache: --cache-dir $EXECUTORCH_NATIVE_HOST_CACHE_DIR)" >&2
    fi

    if [ "$WARM_SINGLE_PROC" = "true" ]; then
        # ── v0.3 warm-path measurement (single-process, --runs N) ────
        # Runs all N iters inside ONE host subprocess so the
        # SessionCache populated on iter 1 is hit by iter 2..N.
        # The host emits one `RUN: iter=<n> ...` line per iter; we
        # rewrite the aggregator prefix to `ITER=<n>` to match the
        # awk block's parse shape below.
        echo "  (--warm: single subprocess, --runs $RUNS)" >&2
        local warm_log
        warm_log="$(mktemp -t "bench-wasi-nn-executorch-runtime.warm.XXXXXX")"
        if ! "$HOST_BIN" \
                --component "$COMPOSED_WASM" \
                --dir "$FIXTURE_DIR:/models" \
                --model "/models/$(basename "$fixture")" \
                --input "/models/$(basename "$input_bin")" \
                --delegate "$delegate" \
                --runs "$RUNS" \
                "${HOST_EXTRA_ARGS[@]}" \
                > "$warm_log" 2>>"$log.stderr"; then
            echo "bench-wasi-nn-executorch-runtime: leg=$leg --warm single-subprocess run failed" >&2
            tail -60 "$log.stderr" >&2
            rm -f "$warm_log"
            return 1
        fi
        # Rewrite each `RUN: iter=<n> ...` line into the aggregator's
        # `ITER=<n> RUN: iter=<n> ...` shape — the awk block reads
        # $1 as `ITER=<n>` and the `RUN:` fields off $2+.
        local run_count=0
        while IFS= read -r line; do
            case "$line" in
                RUN:*)
                    local iter_field
                    iter_field="$(echo "$line" | grep -oE 'iter=[0-9]+' | head -1 | cut -d= -f2)"
                    if [ -z "$iter_field" ]; then
                        echo "bench-wasi-nn-executorch-runtime: leg=$leg --warm RUN line missing iter=: $line" >&2
                        rm -f "$warm_log"
                        return 1
                    fi
                    echo "  $line" >&2
                    echo "ITER=$iter_field $line" >> "$log"
                    run_count=$((run_count + 1))
                    ;;
            esac
        done < "$warm_log"
        rm -f "$warm_log"
        if [ "$run_count" -eq 0 ]; then
            echo "bench-wasi-nn-executorch-runtime: leg=$leg --warm produced no RUN: lines" >&2
            return 1
        fi
        if [ "$run_count" -ne "$RUNS" ]; then
            echo "bench-wasi-nn-executorch-runtime: leg=$leg --warm expected $RUNS RUN: lines, got $run_count" >&2
            return 1
        fi
    else
        # ── v0.2 cold-path baseline (subprocess per iter) ────────────
        # Every iter is a fresh subprocess so the SessionCache never
        # sees an iter 2+; cold_inference_ms and warm_inference_ms_median
        # in the emitted BENCH: line are then within-noise of each
        # other. Byte-comparable to pre-v0.3 numbers.
        for i in $(seq 1 "$RUNS"); do
            echo "--- run $i/$RUNS ($leg) ---" >&2
            local iter_log
            iter_log="$(mktemp -t "bench-wasi-nn-executorch-runtime.iter.XXXXXX")"
            if ! "$HOST_BIN" \
                    --component "$COMPOSED_WASM" \
                    --dir "$FIXTURE_DIR:/models" \
                    --model "/models/$(basename "$fixture")" \
                    --input "/models/$(basename "$input_bin")" \
                    --delegate "$delegate" \
                    --runs 1 \
                    "${HOST_EXTRA_ARGS[@]}" \
                    > "$iter_log" 2>>"$log.stderr"; then
                echo "bench-wasi-nn-executorch-runtime: leg=$leg iteration $i failed" >&2
                tail -40 "$log.stderr" >&2
                rm -f "$iter_log"
                return 1
            fi
            if RUN_LINE="$(grep -m1 '^RUN:' "$iter_log")"; then
                echo "  $RUN_LINE" >&2
                echo "ITER=$i $RUN_LINE" >> "$log"
            else
                echo "bench-wasi-nn-executorch-runtime: leg=$leg iteration $i produced no RUN: line" >&2
                cat "$iter_log" >&2
                rm -f "$iter_log"
                return 1
            fi
            rm -f "$iter_log"
        done
    fi

    # Aggregate the RUN: lines into a single BENCH: line. Same awk
    # shape as bench-wasi-nn-executorch-webgpu.sh — cold/warm split,
    # median + min + max on inference and wall, warm_low_confidence
    # flag when warm samples < 3.
    local model_tag
    model_tag="$(basename "$fixture" .pte)"
    local provider_tag
    if [ "$WARM_SINGLE_PROC" = "true" ]; then
        provider_tag="wasi-nn-executorch-adopt-$leg-warm"
    else
        provider_tag="wasi-nn-executorch-adopt-$leg"
    fi
    local bench_line
    bench_line="$(awk -v runs="$RUNS" -v harness_sha="$HARNESS_SHA" \
        -v model_tag="$model_tag" -v provider="$provider_tag" '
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
        infMed = 0; infMin = 0; infMax = 0
        wallMed = 0; wallMin = 0; wallMax = 0
        if (n > 0) {
          if (n % 2 == 1) infMed = infArr[(n+1)/2]; else infMed = (infArr[n/2] + infArr[n/2+1]) / 2.0
          infMin = infArr[1]; infMax = infArr[n]
        }
        if (m > 0) {
          if (m % 2 == 1) wallMed = wallArr[(m+1)/2]; else wallMed = (wallArr[m/2] + wallArr[m/2+1]) / 2.0
          wallMin = wallArr[1]; wallMax = wallArr[m]
        }

        cold_inf  = (max_iter >= 1) ? inference_ord[1] : 0
        cold_wall = (max_iter >= 1) ? wall_ord[1]      : 0
        warm_n = 0
        for (k = 2; k <= max_iter; k++) if (k in inference_ord) warm_inf_arr[++warm_n] = inference_ord[k]
        warm_m = 0
        for (k = 2; k <= max_iter; k++) if (k in wall_ord)      warm_wall_arr[++warm_m] = wall_ord[k]
        for (a = 1; a <= warm_n; a++) for (b = a + 1; b <= warm_n; b++) if (warm_inf_arr[b] < warm_inf_arr[a]) { t = warm_inf_arr[a]; warm_inf_arr[a] = warm_inf_arr[b]; warm_inf_arr[b] = t }
        for (a = 1; a <= warm_m; a++) for (b = a + 1; b <= warm_m; b++) if (warm_wall_arr[b] < warm_wall_arr[a]) { t = warm_wall_arr[a]; warm_wall_arr[a] = warm_wall_arr[b]; warm_wall_arr[b] = t }
        warm_inf_med = 0
        if (warm_n > 0) {
          if (warm_n % 2 == 1) warm_inf_med = warm_inf_arr[(warm_n + 1) / 2]; else warm_inf_med = (warm_inf_arr[warm_n / 2] + warm_inf_arr[warm_n / 2 + 1]) / 2.0
        }
        warm_wall_med = 0
        if (warm_m > 0) {
          if (warm_m % 2 == 1) warm_wall_med = warm_wall_arr[(warm_m + 1) / 2]; else warm_wall_med = (warm_wall_arr[warm_m / 2] + warm_wall_arr[warm_m / 2 + 1]) / 2.0
        }
        warm_low_conf = (warm_n < 3) ? "true" : "false"

        printf "BENCH: provider=%s model=%s runs=%d inference_median_ms=%.2f inference_min_ms=%.2f inference_max_ms=%.2f wall_median_ms=%.2f wall_min_ms=%.2f cold_inference_ms=%.2f warm_inference_ms_median=%.2f cold_wall_ms=%.2f warm_wall_ms_median=%.2f warm_samples=%d warm_low_confidence=%s harness_sha=%s argmax=%s argmax_value=%s samples=%s\n", provider, model_tag, runs, infMed, infMin, infMax, wallMed, wallMin, cold_inf, warm_inf_med, cold_wall, warm_wall_med, warm_n, warm_low_conf, harness_sha, argmax, argmax_value, samples
      }
    ' "$log")"

    rm -f "$log" "$log.stderr"
    echo "$bench_line"
}

IFS=',' read -ra LEG_LIST <<<"$LEGS"
STATUS=0
BENCH_LINES=()
for leg in "${LEG_LIST[@]}"; do
    if BENCH_LINE="$(run_leg "$leg")"; then
        BENCH_LINES+=("$BENCH_LINE")
    else
        STATUS=1
    fi
    echo
done

echo "=== Summary ===" >&2
printf '%-38s %15s %15s %15s %15s %s\n' \
    "Provider" "inf_med(ms)" "inf_min(ms)" "wall_med(ms)" "wall_min(ms)" "argmax"
echo "-----------------------------------------------------------------------------------------------------------------------"
for line in "${BENCH_LINES[@]}"; do
    prov="$(echo "$line" | grep -oE 'provider=[^ ]+' | head -1 | cut -d= -f2)"
    inf_med="$(echo "$line" | grep -oE 'inference_median_ms=[^ ]+' | head -1 | cut -d= -f2)"
    inf_min="$(echo "$line" | grep -oE 'inference_min_ms=[^ ]+' | head -1 | cut -d= -f2)"
    wall_med="$(echo "$line" | grep -oE 'wall_median_ms=[^ ]+' | head -1 | cut -d= -f2)"
    wall_min="$(echo "$line" | grep -oE 'wall_min_ms=[^ ]+' | head -1 | cut -d= -f2)"
    argm="$(echo "$line" | grep -oE ' argmax=[^ ]+' | head -1 | cut -d= -f2)"
    printf '%-38s %15s %15s %15s %15s %s\n' "$prov" "$inf_med" "$inf_min" "$wall_med" "$wall_min" "$argm"
done
echo

for line in "${BENCH_LINES[@]}"; do
    echo "$line"
done

exit "$STATUS"
