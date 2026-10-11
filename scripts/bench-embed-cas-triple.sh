#!/usr/bin/env bash
# CAS-backed embed benchmark: same model:// ref through 4 lanes.
#
# Proves the cognition-store + wasi-nn-native-host --cognition-cache
# path works uniformly across ORT / LiteRT-CPU / LiteRT-XNNPACK /
# ExecuTorch. Byte-identical first_token_sum across lanes confirms
# CAS round-trip preserves artifact integrity.

set -euo pipefail
cd "$(dirname "$0")/.."

CACHE_ROOT="${COGNITION_CACHE_ROOT:-/tmp/cognition-cache-fresh}"
MODEL_REF="${MODEL_REF:-model://tegmentum/e5-small-v2@2026-08-29}"
FIXTURE_DIR="${EMBED_FIXTURE_DIR:-/tmp/e5-fixture-128}"
RUNS="${INFLECT_BENCH_RUNS:-3}"

# When TRUSTED_KEY is set, threads --require-certification +
# --trusted-key through every lane. Bench fails loud if the manifest
# isn't signed by that key. Run scripts/cognition-cert-demo.sh first
# to sign the manifest at CACHE_ROOT with a key at /tmp/cognition-
# cert-demo/key.pub, then export TRUSTED_KEY=/tmp/cognition-cert-
# demo/key.pub.
TRUSTED_KEY="${TRUSTED_KEY:-}"
TRUST_FLAGS=""
if [ -n "$TRUSTED_KEY" ]; then
    [ -f "$TRUSTED_KEY" ] || { echo "TRUSTED_KEY $TRUSTED_KEY missing" >&2; exit 1; }
    TRUST_FLAGS="--require-certification --trusted-key $TRUSTED_KEY"
    echo "trust-gate: --require-certification --trusted-key $TRUSTED_KEY" >&2
fi

[ -d "$CACHE_ROOT/manifests" ] || {
    echo "ERROR: no manifests at $CACHE_ROOT/manifests — run cognition-populate first" >&2
    exit 1
}
[ -f "$FIXTURE_DIR/input_ids.bin" ] || {
    echo "ERROR: missing $FIXTURE_DIR/input_ids.bin" >&2
    exit 1
}

if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    for _cand in "$HOME/git/executorch"/pip-out/temp.macosx-*/cmake-out; do
        [ -f "$_cand/libexecutorch.a" ] || continue
        EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$_cand"; export EXECUTORCH_RS_EXECUTORCH_LIB_DIR; break
    done
fi
if [ -z "${LITERT_LIB_DIR:-}" ]; then
    LITERT_LIB_DIR="$HOME/git/LiteRT/cmake_build_c_api"; export LITERT_LIB_DIR
fi
export DYLD_LIBRARY_PATH="$LITERT_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"

HOST=target/release/wasi-nn-native-host

echo
echo "=== CAS-backed embed lanes @ 128 tokens (runs=$RUNS per lane) ==="
printf "%-34s %10s %14s %14s %20s\n" "provider" "runtime" "warm_med_ms" "warm_min_ms" "first_token_sum"
echo "-------------------------------------------------------------------------------------------------"

INNER=$((RUNS + 1))

run_lane() {
    local label="$1" component="$2" runtime="$3" delegate_env="${4:-}"
    local err; err=$(mktemp -t bench-cas.XXXX)
    local rc=0
    if [ -n "$delegate_env" ]; then
        "$HOST" \
            --component "$component" \
            --dir "$FIXTURE_DIR:/fixtures" \
            --cognition-cache "$CACHE_ROOT" \
            --image /fixtures \
            --model "$MODEL_REF" \
            --model-runtime "$runtime" \
            --runs 1 \
            $TRUST_FLAGS \
            --env INFLECT_INNER_RUNS="$INNER" \
            --env "LITERT_DELEGATE=$delegate_env" \
            2>"$err" >/dev/null || rc=$?
    else
        "$HOST" \
            --component "$component" \
            --dir "$FIXTURE_DIR:/fixtures" \
            --cognition-cache "$CACHE_ROOT" \
            --image /fixtures \
            --model "$MODEL_REF" \
            --model-runtime "$runtime" \
            --runs 1 \
            $TRUST_FLAGS \
            --env INFLECT_INNER_RUNS="$INNER" \
            2>"$err" >/dev/null || rc=$?
    fi
    if [ $rc -ne 0 ]; then
        printf "%-34s %10s %14s\n" "$label" "$runtime" "SKIP/FAIL"
        tail -2 "$err" >&2
        rm -f "$err"; return
    fi
    local awk_out; awk_out=$(awk '
        /RUN: iter/ {
            inf = 0; warm = 0; fts = ""
            for (i = 1; i <= NF; i++) {
                split($i, kv, "=")
                if (kv[1] == "inference_ms") inf = kv[2] + 0
                else if (kv[1] == "warm") warm = kv[2] + 0
                else if (kv[1] == "first_token_sum") fts = kv[2]
            }
            if (warm == 1) warm_arr[++n] = inf
        }
        END {
            for (i = 1; i <= n; i++) for (j = i+1; j <= n; j++)
                if (warm_arr[j] < warm_arr[i]) { t = warm_arr[i]; warm_arr[i] = warm_arr[j]; warm_arr[j] = t }
            if (n == 0) { print "-,-,-"; exit }
            m = (n % 2 == 1) ? warm_arr[(n+1)/2] : (warm_arr[n/2] + warm_arr[n/2+1]) / 2.0
            printf "%.2f,%.2f,%s\n", m, warm_arr[1], fts
        }' "$err")
    rm -f "$err"
    IFS=',' read -r med min fts <<< "$awk_out"
    printf "%-34s %10s %14s %14s %20s\n" "$label" "$runtime" "$med" "$min" "$fts"
}

TARGET=target/wasm32-wasip1/release
run_lane "embed-ort-native"            "$TARGET/wasi-nn-embed-ort-native-composed.wasm"        "onnx"    ""
run_lane "embed-litert-native"         "$TARGET/wasi-nn-embed-litert-native-composed.wasm"     "tflite"  ""
run_lane "embed-litert-native-xnnpack" "$TARGET/wasi-nn-embed-litert-native-composed.wasm"     "tflite"  "xnnpack"
run_lane "embed-executorch-native"     "$TARGET/wasi-nn-embed-executorch-native-composed.wasm" "pytorch" ""
