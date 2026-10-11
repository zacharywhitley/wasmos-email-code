#!/usr/bin/env bash
# Compose the wasi-nn-executorch-mobilenet-smoke consumer with the
# wasi-nn-executorch-component satisfier — the wasm-side artifact
# `crates/wasi-nn-native-host/` (not yet landed) will load.
#
# ── Naming: -cpu vs. -webgpu ─────────────────────────────────────────
#
# `-cpu` suffix (kept for historical reasons — this used to be CPU-
# only) disambiguates from the peer's DORMANT
# `compose-wasi-nn-executorch-smoke.sh` at scripts/, which targets the
# WebGPU / ExecuTorch-in-wasm lane (v0.2+). This script covers CPU +
# GPU (via the native embedder's CoreML delegate); the .pte fixture's
# baked-in partitioning selects the backend at load time.
#
# ── What this composes ──────────────────────────────────────────────
#
# * SMOKE:     crates/wasi-nn-executorch-mobilenet-smoke     (cdylib)
#   imports:   wasi:nn/*, wasi:cli/*
#   exports:   tegmentum:wasi-nn-executorch-mobilenet-smoke/tester,
#              wasi:cli/run@0.2.3
#
# * SATISFIER: crates/wasi-nn-executorch-component            (cdylib)
#   imports:   host:executorch-runtime/runtime@0.1.0, wasi:cli/*
#   exports:   wasi:nn/*
#
# * COMPOSED (wasmos-compose):
#   imports:   host:executorch-runtime/runtime@0.1.0, wasi:cli/*
#   exports:   tester, wasi:cli/run@0.2.3
#
# The composed artifact is the input to `crates/wasi-nn-native-host/`
# (planned v0.2 follow-up) — a wasmtime binary that satisfies
# `host:executorch-runtime` via
# `executorch-runtime-native::add_executorch_runtime_to_linker` and
# WASI via `wasmtime-wasi::p2::add_to_linker_sync`, then runs the
# composed artifact's `wasi:cli/run.run()` export.
#
# Until wasi-nn-native-host lands, the same underlying executorch
# runtime call path is exercised NATIVELY via
# `crates/executorch-bench-native`, driven by
# `scripts/bench-wasi-nn-executorch-cpu.sh --mode=native-rust`. Both
# paths link the same `executorch = "0.12"` crate against the same
# ExecuTorch C++ 1.4.0 static libs.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

# ── 1. Build the smoke consumer wasm ─────────────────────────────────
echo "==> cargo component build (wasi-nn-executorch-mobilenet-smoke)"
componentize_crate wasi-nn-executorch-mobilenet-smoke
SMOKE="$TARGET/wasi_nn_executorch_mobilenet_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# Stamp the crate source sha next to the smoke wasm — same
# stale-variant fingerprint discipline as the ORT / TVM siblings.
SRC_SHA_HELPER="crates/wasi-nn-executorch-mobilenet-smoke/scripts/compute-src-sha.sh"
if [ -x "$SRC_SHA_HELPER" ]; then
    SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    printf '%s\n' "$SRC_SHA" > "$SMOKE.srcsha"
    echo "    stamped src-sha: $SRC_SHA"
fi

# ── 2. Build the wasi-nn-executorch-component satisfier ──────────────
echo "==> cargo component build (wasi-nn-executorch-component)"
componentize_crate wasi-nn-executorch-component
SATISFIER="$TARGET/wasi_nn_executorch_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

# ── 3. plan-v1 compose (task #1164 Category B): smoke ⇔ satisfier ────
# Routed through cognitionc + wasmos-compose (wac-graph as library)
# instead of the `wac plug` CLI. Byte-parity output; same COMPOSED
# path.
COMPOSED="$TARGET/inflect.composed.wasi-nn-executorch-native.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-executorch-cpu@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 4. Verify remaining imports ──────────────────────────────────────
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# The composed artifact still imports host:executorch-runtime + wasi:*.
# The host:executorch-runtime import is what wasi-nn-native-host
# (planned v0.2 follow-up crate) will satisfy natively via
# add_executorch_runtime_to_linker.
UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|host:executorch-runtime" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "warning: unexpected imports remain (should only be wasi:* and host:executorch-runtime):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
fi

echo
echo "done. next: build wasi-nn-native-host and invoke it as:"
echo "  target/release/wasi-nn-native-host \\"
echo "    --dir \"\$HOME/git/cognition-models/mobilenet-v2-executorch:/models\" \\"
echo "    $COMPOSED \\"
echo "    /models/mobilenet_v2.pte \\"
echo "    /models/mobilenet_v2_sample.bin"
