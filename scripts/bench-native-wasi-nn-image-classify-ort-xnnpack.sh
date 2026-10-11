#!/usr/bin/env bash
# ORT native image-classify with ORT_EP=xnnpack forced. Sibling of
# bench-native-wasi-nn-image-classify-ort.sh (default CPU EP);
# swaps the ORT execution provider via env-var symmetric with
# LITERT_DELEGATE on the LiteRT satisfier.
#
# Measured 2026-08-29: ~1.7x speedup (18.8ms → 10.8ms warm-min)
# vs the default CPU EP on mobilenetv2, byte-identical argmax.

set -euo pipefail
cd "$(dirname "$0")/.."

export ORT_EP=xnnpack

PROVIDER="wasi-nn-image-classify-ort-native-xnnpack"
MODEL_LABEL="mobilenetv2"
ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
FIXTURE_DIR="$ORT_WASM_ROOT/tests/fixtures"
MODEL_FILENAME="mobilenetv2.onnx"
MODEL_ENCODING="onnx"
COMPOSED_NAME="wasi-nn-image-classify-ort-native-xnnpack-composed.wasm"
# plan-v1 (task #1164 Category B): shared with the webgpu-EP sibling — bench does the EP flip via env var, not compose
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
