#!/usr/bin/env bash
# Runs the ORT wasi:nn adopt bench on the EfficientNet-Lite4 fixture
# instead of MobileNetV2. Exercises the same composed .wasm as the
# WebGPU row (browser-webgpu EP by default) but on a larger conv
# model — surfaces XNNPACK EP kernel-coverage gaps + gives a second
# perf datapoint for the ablation story beyond mobilenet.
#
# Fixture provenance: `~/git/onnxruntime-wasm/tests/fixtures/`
# already ships `efficientnet_lite4.ort` (~50 MB) alongside the
# mobilenetv2 files (Aug 9 build). Reference argmax = 916 per
# `efficientnet_lite4_reference.json`.
#
# Combine with `INFLECT_ORT_ASSERT_EP=xnnpack` (or use
# `bench-wasi-nn-ort-xnnpack-efficientnet.sh` — future add) to gate
# on the XNNPACK EP path.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

export WASI_NN_ORT_MODEL=efficientnet_lite4
export WASI_NN_ORT_ARGMAX=916
export WASI_NN_ORT_PROVIDER_TAG="${WASI_NN_ORT_PROVIDER_TAG:-wasi-nn-ort-efficientnet}"

# EfficientNet-Lite4's ONNX graph names its input tensor `images:0`
# (not `data`), and expects NHWC layout [1, 224, 224, 3] (not
# MobileNetV2's NCHW [1, 3, 224, 224]). Total byte count is the
# same 602 112, so EXPECTED_INPUT_LEN's check still holds.
# Consumed by crates/wasi-nn-ort-mobilenet-smoke/src/lib.rs via the
# `ORT_` env allowlist in web/src/runtime/speech.js.
export ORT_INPUT_NAME=images:0
export ORT_INPUT_SHAPE=1,224,224,3

exec bash "$ROOT/scripts/bench-wasi-nn-ort-webgpu.sh" "$@"
