#!/usr/bin/env bash
# Compose the runtime with EACH provider into a self-contained
# inference stack.  Two providers, two composed artifacts:
#
# 1. Cognition portable seam (`tegmentum:ai/inference`):
#    - Plug: inference-provider-openvino.wasm (130 KB)
#    - Out:  composed_openvino_inference.wasm (30 MB)
#    - What piper/whisper/inflect and every other cognition
#      inference consumer imports.
#
# 2. Standard wasi:nn (`wasi:nn/{tensor,graph,inference,errors}`):
#    - Plug: wasi-nn-openvino-component.wasm (109 KB)
#    - Out:  composed_openvino_wasi_nn.wasm (30 MB)
#    - What any external wasi:nn consumer expects.  Works in
#      browsers, WasmEdge, wasmtime, etc.
#
# Both accept the same OpenVINO runtime satisfier.  wac plug
# bridges any wasi version skew between providers and runtime
# (wasi-nn-openvino-component uses wasi 0.2.3 imports,
# openvino_runtime_component uses wasi 0.2.12; wac unifies at
# 0.2.12 on the outer world).
#
# Browser hosts additionally need wasm-eh feature support
# (Chrome 137+, Firefox nightly).

set -euo pipefail

BUILD_DIR="$(cd "$(dirname "$0")" && pwd)/build"
RUNTIME="$BUILD_DIR/openvino_runtime_component.wasm"
TEGMENTUM_PROVIDER="${TEGMENTUM_PROVIDER:-$HOME/git/cognition/target/wasm32-wasip1/release/inference_provider_openvino.wasm}"
WASI_NN_PROVIDER="${WASI_NN_PROVIDER:-$HOME/git/cognition/target/wasm32-wasip1/release/wasi_nn_openvino_component.wasm}"

if [ ! -f "$RUNTIME" ]; then
    echo "ERROR: runtime component missing at $RUNTIME"
    echo "  Run build.sh first."
    exit 1
fi

compose_one() {
    local label="$1" provider="$2" out_basename="$3"
    if [ ! -f "$provider" ]; then
        echo "SKIP $label: provider missing at $provider"
        return 0
    fi
    local out="$BUILD_DIR/$out_basename"
    echo ""
    echo "== $label — wac plug =="
    wac plug --plug "$RUNTIME" "$provider" -o "$out"
    echo "-- WIT (exports) --"
    wasm-tools component wit "$out" | grep -E "^\s*export" | head -6
    echo "-- Compression --"
    brotli -k -q 11 -f "$out" -o "${out}.br"
    gzip -9 -k -f "$out"
    ls -lh "$out" "${out}.br" "${out}.gz" | awk '{printf "  %s  %s\n", $5, $NF}'
}

compose_one "tegmentum:ai/inference" "$TEGMENTUM_PROVIDER" "composed_openvino_inference.wasm"
compose_one "wasi:nn"                "$WASI_NN_PROVIDER"   "composed_openvino_wasi_nn.wasm"

echo ""
echo "== Summary =="
ls -lh "$BUILD_DIR"/*.wasm "$BUILD_DIR"/*.br 2>&1 | awk '{printf "  %-8s  %s\n", $5, $NF}'
