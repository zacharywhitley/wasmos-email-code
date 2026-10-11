#!/usr/bin/env bash
# Bench harness for the wasi-nn ExecuTorch TIERED lane — runs the
# tiered-composed smoke through the `wasi-nn-native-host` binary
# (extended at Phase 5.1 to satisfy `host:graph-loader/loader` and
# wire the SAME `SharedTvmHost` behind `host:executorch-runtime`). Emits
# one `BENCH:` line per leg.
#
# The tiered lane differs from the non-tiered adopt lane
# (`bench-wasi-nn-executorch-adopt.sh`) in one load-bearing way: the
# wasm side never touches `.pte` bytes. Instead the smoke calls
# `host:graph-loader/loader.load-into-tvm-composed(path)` to stage the
# file into a Tiered VM (tvm-wasm, NOT Apache TVM) region on the host,
# then hands a 24-byte TIER header to `wasi:nn/graph::load`. The
# satisfier decodes the header and dispatches through
# `host:executorch-runtime.session::load-by-handle(s)` on the host
# side. See `docs/tvm-tiered-vm-integration-plan.md` §Phase 5 for the
# design frame and this crate's `src/lib.rs` for the guest wire.
#
# ── Correctness gate (Phase 5.1's raison d'être) ─────────────────────
#
# MobileNetV2 argmax=904 on every iter — byte-transparency vs the
# non-tiered `bench-wasi-nn-executorch-adopt.sh --legs=cpu` baseline
# proves the tiered encode/decode pipeline does not corrupt bytes.
# Blesses the same wire for the >4 GiB Llama-Q4 fixture (Phase 5.2,
# blocked on Phase 0 fixture generation).
#
# The harness refuses to emit a `BENCH:` line if any iter's argmax
# != 904 — a divergence signals a real correctness bug in the tiered
# wire (header layout drift, misordered chunks, dead-handle read on
# the host side) that MUST be triaged before shipping the >4 GiB
# extension.
#
# ── Positioning vs. sibling harnesses ────────────────────────────────
#
# * `scripts/bench-wasi-nn-executorch-cpu.sh --mode=native-rust`
#   — direct native rust: fastest path, no wasm; the parity target.
#
# * `scripts/bench-wasi-nn-executorch-adopt.sh`
#   — non-tiered wasm+wasmtime composed lane: `graph::load([bytes])`,
#     no tvm-wasm on the load critical path. The overhead ceiling
#     for putting ExecuTorch inference behind a wasi:nn seam. v0.3
#     landed at 42.7 ms warm CPU.
#
# * THIS script (`bench-wasi-nn-executorch-tiered.sh`)
#   — tiered wasm+wasmtime composed lane: `graph::load([TIER header])`
#     with the .pte staged into a tvm-wasm region on the host. The
#     correctness gate for the >4 GiB path — numbers SHOULD match the
#     non-tiered adopt lane within noise on MobileNetV2 because the
#     work done at inference time is identical; the only extra cost
#     is the one-shot host-side region-write (~a few ms on 14 MB).
#
# ── Leg selection ───────────────────────────────────────────────────
#
# Only `cpu` is supported at Phase 5.1 — the tiered path is
# encoding-agnostic (the .pte's baked-in partitioning selects the
# backend), but the correctness gate only covers the CPU fixture.
# GPU (mobilenet_v2_coreml.pte) is a straightforward follow-up once
# the CPU gate holds green.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
LEGS="cpu"
# Match the sibling v0.3 semantics — --warm runs all N iters inside
# ONE host subprocess so the SessionCache populated on iter 1 is hit
# by iter 2..N (see wasi-nn-native-host/src/native.rs::HostState
# ::session_cache + executorch_runtime_native::SessionCache).
WARM_SINGLE_PROC="false"

for arg in "$@"; do
    case "$arg" in
        --runs=*)    RUNS="${arg#*=}" ;;
        --legs=*)    LEGS="${arg#*=}" ;;
        --warm)      WARM_SINGLE_PROC="true" ;;
        *) echo "unknown arg: $arg (expected --runs=<N>, --legs=cpu, --warm)" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
FIXTURE_DIR="$COGNITION_MODELS_DIR/mobilenet-v2-executorch"

COMPOSED_WASM="$ROOT/target/wasm32-wasip1/release/inflect.composed.wasi-nn-executorch-tiered.wasm"
SMOKE_WASM="$ROOT/target/wasm32-wasip1/release/wasi_nn_executorch_tiered_mobilenet_smoke.wasm"
HOST_BIN="$ROOT/target/release/wasi-nn-native-host"

if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    cat >&2 <<'EOF'

bench-wasi-nn-executorch-tiered: EXECUTORCH_RS_EXECUTORCH_LIB_DIR is
not set. Point at your ExecuTorch cmake-out root (contains
libexecutorch.a at its root + backends/xnnpack/libxnnpack_backend.a
under it).

Typical pip-install path (once install_executorch.sh has run):

    export EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$HOME/git/executorch/pip-out/temp.macosx-*/cmake-out"

EOF
    exit 1
fi

# ── Ensure the composed artifact + host binary are built ─────────────
echo "==> bash scripts/compose-wasi-nn-executorch-tiered.sh"
bash "$ROOT/scripts/compose-wasi-nn-executorch-tiered.sh" >&2 || {
    echo "bench-wasi-nn-executorch-tiered: compose failed" >&2
    exit 1
}

echo "==> scripts/native-build.sh build --release -p wasi-nn-native-host"
NATIVE_BUILD_QUIET=1 ./scripts/native-build.sh build --release -p wasi-nn-native-host >&2 || {
    echo "bench-wasi-nn-executorch-tiered: host binary build failed" >&2
    exit 1
}

if [ ! -x "$HOST_BIN" ]; then
    echo "bench-wasi-nn-executorch-tiered: host binary missing: $HOST_BIN" >&2
    exit 1
fi
if [ ! -f "$COMPOSED_WASM" ]; then
    echo "bench-wasi-nn-executorch-tiered: composed wasm missing: $COMPOSED_WASM" >&2
    exit 1
fi

# ── Stale-variant guard on the tiered smoke wasm ─────────────────────
#
# Same discipline as the non-tiered sibling — the smoke wasm has a
# `.srcsha` file written by the compose script; the awk aggregator's
# `harness_sha` is separate (git HEAD). If a caller manually deletes
# the stamp we surface it here rather than benching stale code.
SRC_SHA_HELPER="$ROOT/crates/wasi-nn-executorch-tiered-mobilenet-smoke/scripts/compute-src-sha.sh"
if [ -x "$SRC_SHA_HELPER" ] && [ -f "$SMOKE_WASM.srcsha" ]; then
    CURRENT_SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    STAMPED_SRC_SHA="$(cat "$SMOKE_WASM.srcsha" | tr -d '[:space:]')"
    if [ "$CURRENT_SRC_SHA" != "$STAMPED_SRC_SHA" ]; then
        echo "bench-wasi-nn-executorch-tiered: tiered smoke wasm is STALE." >&2
        echo "    stamped=$STAMPED_SRC_SHA current=$CURRENT_SRC_SHA" >&2
        echo "    re-run scripts/compose-wasi-nn-executorch-tiered.sh" >&2
        exit 1
    fi
fi

HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"

# ── Correctness gate: MobileNetV2 argmax=904 ─────────────────────────
#
# Any iter's argmax != 904 is a HARD FAIL — the tiered wire has
# corrupted bytes somewhere. This is much worse than a slow-path
# regression; refuse to bless the run.
EXPECTED_ARGMAX=904

# ── Leg dispatch ────────────────────────────────────────────────────
run_leg() {
    local leg="$1"
    local fixture=""
    local delegate=""
    case "$leg" in
        cpu) fixture="$FIXTURE_DIR/mobilenet_v2.pte"; delegate="cpu" ;;
        *) echo "unknown leg: $leg (Phase 5.1 supports cpu only)" >&2; return 2 ;;
    esac

    if [ ! -f "$fixture" ]; then
        cat >&2 <<EOF

bench-wasi-nn-executorch-tiered: fixture missing for leg=$leg — $fixture

Regenerate under the ExecuTorch venv:
    cd ~/git/executorch
    source .venv/bin/activate
    python scripts/export_mobilenet_v2.py
Then copy the .pte file into $FIXTURE_DIR/.
EOF
        return 1
    fi

    local input_bin="$FIXTURE_DIR/mobilenet_v2_sample.bin"
    if [ ! -f "$input_bin" ]; then
        cat >&2 <<EOF

bench-wasi-nn-executorch-tiered: input fixture missing — $input_bin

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

    echo "==> leg=$leg fixture=$(basename "$fixture") runs=$RUNS (tiered wire)" >&2

    local log
    log="$(mktemp -t "bench-wasi-nn-executorch-tiered.$leg.log.XXXXXX")"

    # Optional wasmtime code-cache passthrough — same knob as the
    # sibling adopt harness.
    local -a HOST_EXTRA_ARGS=()
    if [ -n "${EXECUTORCH_NATIVE_HOST_CACHE_DIR:-}" ]; then
        HOST_EXTRA_ARGS+=(--cache-dir "$EXECUTORCH_NATIVE_HOST_CACHE_DIR")
        echo "    (cache: --cache-dir $EXECUTORCH_NATIVE_HOST_CACHE_DIR)" >&2
    fi

    # NB: the tiered smoke reads `.pte` bytes via the HOST-side
    # graph-loader (which opens the file directly on the host, not via
    # a WASI preopen), so `--model` here is a HOST-side absolute path.
    # `--input` still goes through wasi:filesystem in the guest
    # (it's the 602 KiB fp32 tensor, not the model), so it's a
    # GUEST-side preopen path.
    local host_model_path="$fixture"
    local guest_input_path="/models/$(basename "$input_bin")"

    if [ "$WARM_SINGLE_PROC" = "true" ]; then
        # ── v0.3 warm-path measurement (single-process, --runs N) ────
        echo "  (--warm: single subprocess, --runs $RUNS)" >&2
        local warm_log
        warm_log="$(mktemp -t "bench-wasi-nn-executorch-tiered.warm.XXXXXX")"
        if ! "$HOST_BIN" \
                --component "$COMPOSED_WASM" \
                --dir "$FIXTURE_DIR:/models" \
                --model "$host_model_path" \
                --input "$guest_input_path" \
                --delegate "$delegate" \
                --runs "$RUNS" \
                "${HOST_EXTRA_ARGS[@]}" \
                > "$warm_log" 2>>"$log.stderr"; then
            echo "bench-wasi-nn-executorch-tiered: leg=$leg --warm single-subprocess run failed" >&2
            tail -60 "$log.stderr" >&2
            rm -f "$warm_log"
            return 1
        fi
        local run_count=0
        while IFS= read -r line; do
            case "$line" in
                RUN:*)
                    local iter_field
                    iter_field="$(echo "$line" | grep -oE 'iter=[0-9]+' | head -1 | cut -d= -f2)"
                    if [ -z "$iter_field" ]; then
                        echo "bench-wasi-nn-executorch-tiered: leg=$leg --warm RUN line missing iter=: $line" >&2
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
            echo "bench-wasi-nn-executorch-tiered: leg=$leg --warm produced no RUN: lines" >&2
            return 1
        fi
        if [ "$run_count" -ne "$RUNS" ]; then
            echo "bench-wasi-nn-executorch-tiered: leg=$leg --warm expected $RUNS RUN: lines, got $run_count" >&2
            return 1
        fi
    else
        # ── v0.2 cold-path baseline (subprocess per iter) ────────────
        for i in $(seq 1 "$RUNS"); do
            echo "--- run $i/$RUNS ($leg) ---" >&2
            local iter_log
            iter_log="$(mktemp -t "bench-wasi-nn-executorch-tiered.iter.XXXXXX")"
            if ! "$HOST_BIN" \
                    --component "$COMPOSED_WASM" \
                    --dir "$FIXTURE_DIR:/models" \
                    --model "$host_model_path" \
                    --input "$guest_input_path" \
                    --delegate "$delegate" \
                    --runs 1 \
                    "${HOST_EXTRA_ARGS[@]}" \
                    > "$iter_log" 2>>"$log.stderr"; then
                echo "bench-wasi-nn-executorch-tiered: leg=$leg iteration $i failed" >&2
                tail -40 "$log.stderr" >&2
                rm -f "$iter_log"
                return 1
            fi
            if RUN_LINE="$(grep -m1 '^RUN:' "$iter_log")"; then
                echo "  $RUN_LINE" >&2
                echo "ITER=$i $RUN_LINE" >> "$log"
            else
                echo "bench-wasi-nn-executorch-tiered: leg=$leg iteration $i produced no RUN: line" >&2
                cat "$iter_log" >&2
                rm -f "$iter_log"
                return 1
            fi
            rm -f "$iter_log"
        done
    fi

    # ── Correctness gate: every RUN: line's argmax MUST equal 904 ────
    #
    # The tiered wire's whole point is byte-transparency; the
    # correctness gate is the small-model regression that proves it.
    local bad_argmax
    bad_argmax="$(awk '
        /^ITER=[0-9]+ RUN:/ {
            for (i = 3; i <= NF; i++) {
                split($i, kv, "=")
                if (kv[1] == "argmax") {
                    if (kv[2] != "'"$EXPECTED_ARGMAX"'") {
                        printf "iter=%s got argmax=%s expected=%s\n", $1, kv[2], "'"$EXPECTED_ARGMAX"'"
                    }
                }
            }
        }' "$log")"
    if [ -n "$bad_argmax" ]; then
        echo "bench-wasi-nn-executorch-tiered: CORRECTNESS FAIL — tiered wire corrupted bytes:" >&2
        printf '%s\n' "$bad_argmax" >&2
        echo "    argmax != $EXPECTED_ARGMAX signals a real bug in the tiered encode/decode" >&2
        echo "    pipeline (header drift, misordered chunks, dead-handle read). DO NOT SHIP." >&2
        rm -f "$log" "$log.stderr"
        return 1
    fi
    echo "  correctness gate: every iter argmax == $EXPECTED_ARGMAX" >&2

    # Aggregate the RUN: lines into a single BENCH: line. Same awk
    # shape as bench-wasi-nn-executorch-adopt.sh so a downstream
    # aggregator can slot the tiered numbers into the same table.
    local model_tag
    model_tag="$(basename "$fixture" .pte)"
    local provider_tag
    if [ "$WARM_SINGLE_PROC" = "true" ]; then
        provider_tag="wasi-nn-executorch-tiered-$leg-warm"
    else
        provider_tag="wasi-nn-executorch-tiered-$leg"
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

echo "=== Summary (tiered wire — MobileNetV2 correctness gate) ===" >&2
printf '%-42s %15s %15s %15s %15s %s\n' \
    "Provider" "inf_med(ms)" "inf_min(ms)" "wall_med(ms)" "wall_min(ms)" "argmax"
echo "-----------------------------------------------------------------------------------------------------------------------"
for line in "${BENCH_LINES[@]}"; do
    prov="$(echo "$line" | grep -oE 'provider=[^ ]+' | head -1 | cut -d= -f2)"
    inf_med="$(echo "$line" | grep -oE 'inference_median_ms=[^ ]+' | head -1 | cut -d= -f2)"
    inf_min="$(echo "$line" | grep -oE 'inference_min_ms=[^ ]+' | head -1 | cut -d= -f2)"
    wall_med="$(echo "$line" | grep -oE 'wall_median_ms=[^ ]+' | head -1 | cut -d= -f2)"
    wall_min="$(echo "$line" | grep -oE 'wall_min_ms=[^ ]+' | head -1 | cut -d= -f2)"
    argm="$(echo "$line" | grep -oE ' argmax=[^ ]+' | head -1 | cut -d= -f2)"
    printf '%-42s %15s %15s %15s %15s %s\n' "$prov" "$inf_med" "$inf_min" "$wall_med" "$wall_min" "$argm"
done
echo

for line in "${BENCH_LINES[@]}"; do
    echo "$line"
done

exit "$STATUS"
