#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

PROVIDER="wasi-nn-image-classify-ort-native"
MODEL_LABEL="mobilenetv2"
ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
FIXTURE_DIR="$ORT_WASM_ROOT/tests/fixtures"
MODEL_FILENAME="mobilenetv2.onnx"
MODEL_ENCODING="onnx"
COMPOSED_NAME="wasi-nn-image-classify-ort-native-composed.wasm"
# plan-v1 (task #1164 Category B): composed inline by plan_compose_pair.
COMPOSE_SCRIPT="scripts/compose-image-classify-ort-native-plan.sh"

for arg in "$@"; do
    case "$arg" in
        --runs=*) INFLECT_BENCH_RUNS="${arg#*=}"; export INFLECT_BENCH_RUNS ;;
        *) echo "unknown arg: $arg (expected --runs=<N>)" >&2; exit 2 ;;
    esac
done

# shellcheck source=./lib/native-image-classify-common.sh
. "$(dirname "$0")/lib/native-image-classify-common.sh"
native_ic_run
