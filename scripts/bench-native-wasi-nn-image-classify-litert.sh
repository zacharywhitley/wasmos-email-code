#!/usr/bin/env bash
# Bench harness for the wasi-nn-image-classify-litert NATIVE lane.
# Driver + aggregation live in scripts/lib/native-image-classify-common.sh.

set -euo pipefail
cd "$(dirname "$0")/.."

PROVIDER="wasi-nn-image-classify-litert-native"
MODEL_LABEL="mobilenetv2"
FIXTURE_DIR="${MOBILENET_LITERT_ROOT:-$HOME/git/cognition-models/mobilenet-v2-litert}"
MODEL_FILENAME="mobilenet_v2_1.0_224.tflite"
MODEL_ENCODING=""  # LiteRT default; smoke's parse_encoding maps empty → Tensorflowlite
COMPOSED_NAME="wasi-nn-image-classify-litert-native-composed.wasm"
# plan-v1 (task #1164 Category B): composed inline by plan_compose_pair.
COMPOSE_SCRIPT="scripts/compose-image-classify-litert-native-plan.sh"

# Args: --runs=N passthrough to INFLECT_BENCH_RUNS
for arg in "$@"; do
    case "$arg" in
        --runs=*) INFLECT_BENCH_RUNS="${arg#*=}"; export INFLECT_BENCH_RUNS ;;
        *) echo "unknown arg: $arg (expected --runs=<N>)" >&2; exit 2 ;;
    esac
done

# shellcheck source=./lib/native-image-classify-common.sh
. "$(dirname "$0")/lib/native-image-classify-common.sh"
native_ic_run
