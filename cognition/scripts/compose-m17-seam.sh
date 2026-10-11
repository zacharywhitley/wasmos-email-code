#!/usr/bin/env bash
# scripts/compose-m17-seam.sh — thin wrapper closing the M17 §7.1
# compose seam without running the full adopt-mode pipeline.
#
# Delegates to `scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu
# --stop-after=compose` which produces the provider-side wac-plug
# artifact and stops before the shared adopt-mode pipeline
# (wasi-stack + wasmcm-transpile + publish).  See M17 completion
# §7.1 for the gate this closes; the underlying script is the
# canonical entry point.
#
# Prerequisites:
#   1. Cognition-side satisfier built:
#        bash crates/wasi-nn-ort-component/scripts/build-variant-webgpu.sh
#   2. Producer-side ORT-wasm runtime component available:
#        (default) $HOME/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm
#      Override via $ORT_WASM_RT.  The component MUST export
#      `host:onnx-runtime/runtime@0.1.0`.

set -euo pipefail

cd "$(dirname "$0")/.."

exec bash scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu --stop-after=compose "$@"
