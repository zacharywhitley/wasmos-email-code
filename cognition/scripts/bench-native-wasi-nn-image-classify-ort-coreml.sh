#!/usr/bin/env bash
# ORT native image-classify with ORT_EP=coreml forced. Sibling of
# bench-native-wasi-nn-image-classify-ort-xnnpack.sh; swaps the ORT
# execution provider to Apple's CoreML (routes ops that CoreML
# accepts through ANE/GPU, falls back to CPU for the rest).
#
# Fills the "ORT · Native · GPU" cell of the engine bench matrix.
# On MobileNetV2 op-set CoreML may partially delegate; the leg is
# still valid whichever ops fall back — CoreML EP handles its own
# op-support gating internally.

set -euo pipefail
cd "$(dirname "$0")/.."

export ORT_EP=coreml

PROVIDER="wasi-nn-image-classify-ort-native-coreml"
MODEL_LABEL="mobilenetv2"
ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
FIXTURE_DIR="$ORT_WASM_ROOT/tests/fixtures"
MODEL_FILENAME="mobilenetv2.onnx"
MODEL_ENCODING="onnx"
COMPOSED_NAME="wasi-nn-image-classify-ort-native-coreml-composed.wasm"
# plan-v1: shared compose recipe with the xnnpack + webgpu siblings —
# EP switch happens via env var, not compose.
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
