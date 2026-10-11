#!/usr/bin/env bash
# Rebuild + compose the native-shape detect.composed.wasm with the
# `wasmos-artifact-service` cargo feature on, so model loading routes
# through `host:artifact-service/service@0.2.1` instead of
# `std::fs::read` → wasi:filesystem.
#
# Workaround (a) from docs/browser-wasi-wit-components-remaining-
# 2026-10-01.md: sidesteps the wasi-browser-fs ↔ preview1-adapter
# preopens blocker.
#
# Output: dist/detect.composed.wasm — ready for the WIT-components
# compose that bundles it with wasi-browser-* implementors.

set -euo pipefail

cd "$(dirname "$0")/.."
. scripts/lib/componentize.sh
. scripts/lib/plan-compose.sh

TARGET=target/wasm32-wasip1/release

echo "==> rebuilding inference-provider-ort with --features wasmos-artifact-service"
componentize_crate inference-provider-ort --build-args --features wasmos-artifact-service

echo "==> rebuilding detect-component"
componentize_crate detect-component

echo "==> composing detect.composed.wasm"
rm -rf target/plan-composition/cognition_detect-full0.1.0
plan_compose_pair \
    --package cognition:detect-full@0.1.0 \
    --smoke "$TARGET/detect_component.wasm" \
    --plug inference="$TARGET/inference_provider_ort.wasm" \
    --output "$TARGET/detect.composed.wasm"

echo "==> staging to dist/"
cp "$TARGET/detect.composed.wasm" dist/detect.composed.wasm

echo "==> composed imports:"
wasm-tools component wit dist/detect.composed.wasm | grep -E "^\s*import" | head -15
