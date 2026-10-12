#!/usr/bin/env bash
# scripts/build-openvino-composed.sh — builds the composed
# OpenVINO wasi:nn / tegmentum:ai/inference artifacts that
# cognition-openvino-adapter-host::composed_wasm_{invoke,instantiate}
# load. Three outputs under
# `crates/openvino-runtime-wasm-component/build/`:
#
#   - `openvino_runtime_component.wasm` — the runtime (openvino-
#     wasi-spike's static OpenVINO libs linked + wit-bindgen glue;
#     ~30 MB).  Built by build.sh via wasi-sdk 34.
#   - `composed_openvino_inference.wasm` — runtime + inference-
#     provider-openvino (exports `tegmentum:ai/inference`).
#   - `composed_openvino_wasi_nn.wasm` — runtime + wasi-nn-
#     openvino-component (exports `wasi:nn/*`).
#
# Requirements:
#   - wasi-sdk 34 at ~/.tegmentum/wsvm/34
#   - openvino-wasi-spike built: ~/git/openvino-wasi-spike/openvino/
#     bin/ia32/Release/libopenvino_*.a present
#   - wasm-tools + wac on PATH

set -euo pipefail

cd "$(dirname "$0")/.."

CRATE_DIR="$(pwd)/crates/openvino-runtime-wasm-component"

echo "== build.sh — runtime wasm =="
bash "$CRATE_DIR/build.sh"

echo "== cargo build + componentize providers =="
bash scripts/native-build.sh build --release --target wasm32-wasip1 \
    -p inference-provider-openvino -p wasi-nn-openvino-component

ADAPTER="${WASI_ADAPTER:-$HOME/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/wasi-preview1-component-adapter-provider-46.0.1/artefacts/wasi_snapshot_preview1.reactor.wasm}"
for crate in inference_provider_openvino wasi_nn_openvino_component; do
    core="target/wasm32-wasip1/release/${crate}.wasm"
    wasm-tools component new "$core" \
        --adapt "wasi_snapshot_preview1=$ADAPTER" \
        -o "${core}.tmp"
    mv -f "${core}.tmp" "$core"
done

echo "== compose.sh — plug providers =="
TEGMENTUM_PROVIDER="$(pwd)/target/wasm32-wasip1/release/inference_provider_openvino.wasm" \
WASI_NN_PROVIDER="$(pwd)/target/wasm32-wasip1/release/wasi_nn_openvino_component.wasm" \
    bash "$CRATE_DIR/compose.sh"
