#!/usr/bin/env bash
# scripts/build-wasi-nn-executorch-mobilenet-smoke.sh — builds the
# `crates/wasi-nn-executorch-mobilenet-smoke/` guest component used
# by `cognition-wasi-nn-native-host-w48::wasi_guest_smoke`.
#
# The guest imports the four wasi:nn interfaces plus wasi:cli so the
# host side can drive it as a wasi:cli/command. Built through the
# shared `componentize.sh` helper (same wit-bindgen 0.44 +
# wasm-tools component new path the text-generation llama build uses).
#
# Overrides:
#   PROFILE=debug  (default: release)

set -euo pipefail

. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

PROFILE="${PROFILE:-release}"

echo "[build-wasi-nn-executorch-mobilenet-smoke] cargo build --${PROFILE}"
componentize_crate wasi-nn-executorch-mobilenet-smoke

BUILT_WASM="target/wasm32-wasip1/${PROFILE}/wasi_nn_executorch_mobilenet_smoke.wasm"
if [ ! -f "$BUILT_WASM" ]; then
    echo "error: expected output not found at $BUILT_WASM" >&2
    exit 1
fi

# Round-trip check: the four wasi:nn imports must be there.
WIT_OUT=$(wasm-tools component wit "$BUILT_WASM")
for iface in tensor graph inference errors; do
    if ! echo "$WIT_OUT" | grep -q "wasi:nn/${iface}"; then
        echo "error: built component does not import wasi:nn/${iface}" >&2
        exit 1
    fi
done

SIZE=$(wc -c < "$BUILT_WASM" | tr -d ' ')
echo "[build-wasi-nn-executorch-mobilenet-smoke] wrote $BUILT_WASM ($SIZE bytes)"
