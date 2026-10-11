#!/usr/bin/env bash
# scripts/build-image-classification-vit-component-wasi-nn.sh —
# guest-inference sibling of build-image-classification-vit-
# component-ort.sh. Builds `crates/cognition-vit-component-
# wasi-nn/` into a wasi-p2 component via cargo-component,
# exporting the standard `tegmentum:ai/image-classification
# @0.1.0` interface but routing session load + compute through
# the WASI-standard `wasi:nn` interfaces instead of the
# cognition-specific `host:onnx-runtime` import.
#
# Portability payoff — the SAME wasm bundle runs against any
# wasi:nn provider:
#
#   * cognition-wasi-nn-native-host — wasmtime-wasi-nn's ORT
#     / OpenVINO / PyTorch built-ins on wasmtime.
#   * wasi-nn-ort-component + wac plug — component-level
#     provider on top of host:onnx-runtime.
#   * wasi-nn-litert-component-static — LiteRT compiled to
#     wasm-static. Guest-side inference (no host ORT).
#   * wasi-nn-tvm-* — Apache TVM's wasm-compiled graphs.
#
# One guest, many backends — contrast with the -ort variant
# pinned to host:onnx-runtime.
#
# Requirements:
#   - cargo-component installed
#   - wasm-tools installed (WIT round-trip check)
#
# Overrides:
#   TG_PROFILE=debug  (default: release)

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

PROFILE="${TG_PROFILE:-release}"

echo "[build-image-classification-vit-component-wasi-nn] cargo component build --${PROFILE}"
componentize_crate cognition-vit-component-wasi-nn

BUILT_WASM="target/wasm32-wasip1/${PROFILE}/cognition_vit_component_wasi_nn.wasm"
if [ ! -f "$BUILT_WASM" ]; then
    echo "error: expected output not found at $BUILT_WASM" >&2
    exit 1
fi

# WIT round-trip: the export must be present AND all four
# wasi:nn imports must be there (tensor / graph / inference /
# errors).
WIT_OUT=$(wasm-tools component wit "$BUILT_WASM")
if ! echo "$WIT_OUT" | grep -q "tegmentum:ai/image-classification"; then
    echo "error: built component does not export tegmentum:ai/image-classification" >&2
    exit 1
fi
for iface in tensor graph inference errors; do
    if ! echo "$WIT_OUT" | grep -q "wasi:nn/${iface}"; then
        echo "error: built component does not import wasi:nn/${iface}" >&2
        exit 1
    fi
done

mkdir -p dist
DEST="dist/image-classification.vit.wasi-nn.wasm"
cp "$BUILT_WASM" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[build-image-classification-vit-component-wasi-nn] wrote $DEST ($SIZE bytes)"
echo "[build-image-classification-vit-component-wasi-nn] imports + exports:"
wasm-tools component wit "$DEST" | grep -E "^  (import|export)" | sed 's/^/  /'
