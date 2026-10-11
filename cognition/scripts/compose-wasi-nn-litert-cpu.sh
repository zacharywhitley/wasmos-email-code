#!/usr/bin/env bash
# Compose the wasi-nn-litert-mobilenet-smoke consumer with the
# wasi-nn-litert-component satisfier — the wasm-side artifact
# `crates/litert-native-host/` loads.
#
# ── Naming: -cpu vs. -webgpu ─────────────────────────────────────────
#
# `-cpu` suffix follows the executorch peer's discipline. Phase 4
# lands the CPU + XNNPACK lanes; the -webgpu variant that hangs the
# LiteRT ml_drift_delegate onto browser:webgpu is a Phase 5+ concern.
#
# ── What this composes ──────────────────────────────────────────────
#
# * SMOKE:     crates/wasi-nn-litert-mobilenet-smoke     (cdylib)
#   imports:   wasi:nn/*, wasi:cli/*
#   exports:   tegmentum:wasi-nn-litert-mobilenet-smoke/tester,
#              wasi:cli/run@0.2.3
#
# * SATISFIER: crates/wasi-nn-litert-component           (cdylib)
#   imports:   host:litert-runtime/runtime@0.1.0, wasi:cli/*
#   exports:   wasi:nn/*
#
# * COMPOSED (wasmos-compose):
#   imports:   host:litert-runtime/runtime@0.1.0, wasi:cli/*
#   exports:   tester, wasi:cli/run@0.2.3
#
# The composed artifact is the input to `crates/litert-native-host/` —
# a wasmtime binary that satisfies `host:litert-runtime` via
# `litert-runtime-native::add_litert_runtime_to_linker` (which wraps
# libtensorflowlite_c) and WASI via
# `wasmtime-wasi::p2::add_to_linker_sync`, then runs the composed
# artifact's `wasi:cli/run.run()` export.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

# ── 1. Build the smoke consumer wasm ─────────────────────────────────
echo "==> cargo component build (wasi-nn-litert-mobilenet-smoke)"
componentize_crate wasi-nn-litert-mobilenet-smoke
SMOKE="$TARGET/wasi_nn_litert_mobilenet_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# ── 2. Build the wasi-nn-litert-component satisfier ──────────────────
echo "==> cargo component build (wasi-nn-litert-component)"
componentize_crate wasi-nn-litert-component
SATISFIER="$TARGET/wasi_nn_litert_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

# ── 3. wasmos-compose: smoke consumer ⇔ satisfier ──────────────────────────
COMPOSED="$TARGET/wasi-nn-litert-composed.wasm"
# plan-v1 compose (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-litert-cpu@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 4. Verify remaining imports ──────────────────────────────────────
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# The composed artifact still imports host:litert-runtime + wasi:*.
# The host:litert-runtime import is what litert-native-host satisfies
# natively via add_litert_runtime_to_linker.
UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|host:litert-runtime" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "warning: unexpected imports remain (should only be wasi:* and host:litert-runtime):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
fi

echo
echo "done. next: build litert-native-host (with LITERT_LIB_DIR set) and invoke as:"
echo "  LITERT_LIB_DIR=\$HOME/git/LiteRT/cmake_build_c_api \\"
echo "  cargo build --release -p litert-native-host"
echo
echo "  target/release/litert-native-host \\"
echo "    --component $COMPOSED \\"
echo "    --dir \"\$HOME/git/cognition-models/mobilenet-v2-litert:/models\" \\"
echo "    --model /models/mobilenet_v2_1.0_224.tflite \\"
echo "    --input /models/mobilenet_v2_1.0_224_sample.bin \\"
echo "    --delegate cpu"
