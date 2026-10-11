#!/usr/bin/env bash
# Compose the wasi-nn-litert-mobilenet-smoke consumer with the
# wasi-nn-litert-component satisfier AND the wasm-side static-linked
# litert-runtime-component — producing a fully wasm-native inference
# artifact that runs under stock `wasmtime run`, no host bind
# required.
#
# ── Difference from compose-wasi-nn-litert-cpu.sh (Phase 4) ─────────
#
# The Phase-4 script (`compose-wasi-nn-litert-cpu.sh`) composed only
# the smoke + satisfier; the resulting artifact retained an import
# of `host:litert-runtime/runtime@0.1.0` that a bespoke wasmtime host
# (`crates/litert-native-host/`) satisfied natively by linking
# `libtensorflowlite_c.dylib` via `litert-runtime-native`.
#
# Phase 4.5 lifts the LiteRT runtime INTO wasm by consuming
# `litert-runtime-component.wasm` from the litert-wasm sibling repo
# (built via `cargo component build -p litert-runtime-component`
# against `$LITERT_SRC/cmake_build_wasi_sdk/*.a`). One additional
# `wac plug` fuses that runtime into the composition, dropping the
# `host:litert-runtime` import entirely; the artifact then only imports
# `wasi:*` and runs under any preview-2 host — including
# `wasmtime run` — with zero LiteRT-specific host wiring.
#
# ── What this composes ──────────────────────────────────────────────
#
# * SMOKE:     crates/wasi-nn-litert-mobilenet-smoke (cdylib)
#   imports:   wasi:nn/*, wasi:cli/*
#   exports:   tegmentum:wasi-nn-litert-mobilenet-smoke/tester,
#              wasi:cli/run@0.2.3
#
# * SATISFIER: crates/wasi-nn-litert-component (cdylib)
#   imports:   host:litert-runtime/runtime@0.1.0, wasi:cli/*
#   exports:   wasi:nn/*
#
# * RUNTIME:   crates/litert-runtime-component (cdylib)
#   imports:   wasi:cli/*, wasi:filesystem/*, wasi:clocks/*, wasi:random/*
#              (the wasi p1→p2 adapter surface pulled in by wasi-libc /
#              wit-bindgen when the vendored TFLite C++ archives call
#              through to libc — no wasi:nn, no host:litert-runtime)
#   exports:   host:litert-runtime/runtime@0.1.0
#
# * COMPOSED (wasmos-compose, two-step):
#   step 1:  SATISFIER + RUNTIME → step1 (satisfier's
#            host:litert-runtime import fused with runtime's export)
#   step 2:  SMOKE + step1 → composed (smoke's wasi:nn imports
#            fused with satisfier's wasi:nn exports)
#   imports:   wasi:* only (all satisfiable by stock wasmtime CLI)
#   exports:   tester, wasi:cli/run@0.2.3
#
# The two-step form is required: wac plug only wires the SOCKET's
# imports from a single set of PLUGS in one pass. Composing all three
# at once (`wac plug SMOKE --plug SATISFIER --plug RUNTIME`) leaves
# the satisfier's `host:litert-runtime` import unresolved because that
# import belongs to a PLUG rather than the SOCKET.
#
# ── Env vars ────────────────────────────────────────────────────────
#
# LITERT_WASI_BUILD_DIR   passed through to litert-runtime-component's
#                         build.rs. Default: $HOME/git/LiteRT/cmake_build_wasi_sdk.
#                         The wasi-sdk archives must be produced BEFORE
#                         this script runs:
#                           bash scripts/build-litert-wasi-sdk.sh
#                         (NOT `--with-xnnpack` — see
#                         docs/litert-wasm-phases/PHASE_4_5_FINDINGS.md
#                         §"XNNPACK / FP16 SIMD blocker" for why the base
#                         build is required for Phase 4.5.)

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

LITERT_WASI_BUILD_DIR="${LITERT_WASI_BUILD_DIR:-$HOME/git/LiteRT/cmake_build_wasi_sdk}"

if [ ! -f "$LITERT_WASI_BUILD_DIR/libtensorflowlite_c.a" ]; then
    cat >&2 <<EOF

compose-wasi-nn-litert-static-cpu: wasi-sdk build artifacts missing at
$LITERT_WASI_BUILD_DIR/libtensorflowlite_c.a.
Produce them first:
    bash scripts/build-litert-wasi-sdk.sh
(do NOT pass --with-xnnpack — see
 docs/litert-wasm-phases/PHASE_4_5_FINDINGS.md §"XNNPACK / FP16 SIMD blocker".)

EOF
    exit 2
fi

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

# ── 3. Build the wasm-side litert-runtime-component ──────────────────
#
# In-workspace since the litert-wasm→cognition fold (2026-08-23).
# build.rs consumes LITERT_WASI_BUILD_DIR to find the pre-built `.a`
# archives.
echo "==> cargo component build (litert-runtime-component)"
LITERT_WASI_BUILD_DIR="$LITERT_WASI_BUILD_DIR" \
    componentize_crate litert-runtime-component

RUNTIME="$TARGET/litert_runtime_component.wasm"
if [ ! -f "$RUNTIME" ]; then
    echo "error: litert-runtime-component wasm missing: $RUNTIME" >&2
    exit 1
fi
echo "    runtime: $RUNTIME ($(du -h "$RUNTIME" | cut -f1))"

# ── 4. plan-v1: satisfier ← runtime, then smoke ← step1 ──────────────
# (task #1164 Category B). Two-step to fuse host:litert-runtime
# before plugging into smoke — see the header comment about
# wac plug only wiring the socket's direct imports.
STEP1="$TARGET/wasi-nn-litert-static-step1.wasm"
COMPOSED="$TARGET/wasi-nn-litert-static-composed.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-litert-static-step1@0.1.0 \
    --smoke "$SATISFIER" \
    --plug runtime="$RUNTIME" \
    --output "$STEP1"
if wasm-tools component wit "$STEP1" | grep -qE '^\s*import host:litert-runtime'; then
    echo "error: step1 still imports host:litert-runtime — plan-v1 did not fuse" >&2
    wasm-tools component wit "$STEP1" | grep '^  import'
    exit 1
fi
plan_compose_pair \
    --package cognition:wasi-nn-litert-static-cpu@0.1.0 \
    --smoke "$SMOKE" \
    --plug provider="$STEP1" \
    --output "$COMPOSED"
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 5. Verify remaining imports (wasi:* only) ────────────────────────
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain (should only be wasi:*):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo
echo "done. bench with:"
echo "  bash scripts/bench-wasi-nn-litert-static-cpu.sh"
echo
echo "or invoke directly with wasmtime:"
echo "  wasmtime run --dir \$HOME/git/cognition-models/mobilenet-v2-litert::/models \\"
echo "    $COMPOSED \\"
echo "    /models/mobilenet_v2_1.0_224.tflite \\"
echo "    /models/mobilenet_v2_1.0_224_sample.bin \\"
echo "    cpu"
