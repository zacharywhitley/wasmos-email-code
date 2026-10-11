#!/usr/bin/env bash
# Compose the wasi-nn-litert-mobilenet-smoke consumer with the
# wasi-nn-litert-component satisfier AND the wasm-side static-linked
# litert-runtime-component built with the XNNPACK arm active — Phase 5.1.
#
# Sibling of scripts/compose-wasi-nn-litert-static-cpu.sh; the ONLY
# runtime difference is that the litert-runtime-component here was
# built against a wasi-sdk tree produced with `--with-xnnpack`, and
# its build.rs emitted `cfg(litert_xnnpack_linked)`, which activates
# the delegate::xnnpack arm in the Guest impl. The composed artifact
# shape (imports/exports) is byte-identical; only the actual delegate
# used at runtime differs — see
# docs/litert-wasm-phases/PHASE_5_1_FINDINGS.md for the wasm-tools
# 1.254 opcode-validation fix that made this possible.
#
# ── Env vars ────────────────────────────────────────────────────────
#
# LITERT_WASI_BUILD_DIR   passed through to litert-runtime-component's
#                         build.rs. Default: $HOME/git/LiteRT/cmake_build_wasi_sdk.
#                         The wasi-sdk archives MUST be produced WITH
#                         --with-xnnpack for Phase 5.1:
#                           bash scripts/build-litert-wasi-sdk.sh --clean --with-xnnpack
#                         Without --with-xnnpack the resulting composed
#                         artifact will silently fall back to the CPU
#                         reference kernels (delegate::xnnpack returns
#                         `unsupported` and load fails).

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

LITERT_WASI_BUILD_DIR="${LITERT_WASI_BUILD_DIR:-$HOME/git/LiteRT/cmake_build_wasi_sdk}"

if [ ! -f "$LITERT_WASI_BUILD_DIR/libtensorflowlite_c.a" ]; then
    cat >&2 <<EOF

compose-wasi-nn-litert-static-xnnpack: wasi-sdk build artifacts missing at
$LITERT_WASI_BUILD_DIR/libtensorflowlite_c.a.
Produce them first (WITH --with-xnnpack for Phase 5.1):
    bash scripts/build-litert-wasi-sdk.sh --clean --with-xnnpack

EOF
    exit 2
fi

if [ ! -f "$LITERT_WASI_BUILD_DIR/_deps/xnnpack-build/libXNNPACK.a" ]; then
    cat >&2 <<EOF

compose-wasi-nn-litert-static-xnnpack: libXNNPACK.a not found at
$LITERT_WASI_BUILD_DIR/_deps/xnnpack-build/libXNNPACK.a — the
wasi-sdk build was produced WITHOUT --with-xnnpack. Rebuild:
    bash scripts/build-litert-wasi-sdk.sh --clean --with-xnnpack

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

# ── 3. Build the wasm-side litert-runtime-component (XNNPACK arm) ────
#
# In-workspace since the litert-wasm→cognition fold (2026-08-23).
# Rebuild forced so cargo-component notices the presence of libXNNPACK.a
# and re-emits `cfg(litert_xnnpack_linked)`. build.rs runs
# `rerun-if-env-changed=LITERT_WASI_BUILD_DIR` but not
# `rerun-if-changed=path/to/libXNNPACK.a`, so a stale target cache from
# a base build won't pick up a fresh --with-xnnpack rebuild without
# an explicit touch of the env variable.
echo "==> cargo component build (litert-runtime-component, XNNPACK arm)"
LITERT_WASI_BUILD_DIR="$LITERT_WASI_BUILD_DIR" \
    componentize_crate litert-runtime-component

RUNTIME="$TARGET/litert_runtime_component.wasm"
if [ ! -f "$RUNTIME" ]; then
    echo "error: litert-runtime-component wasm missing: $RUNTIME" >&2
    exit 1
fi
echo "    runtime: $RUNTIME ($(du -h "$RUNTIME" | cut -f1))"

# ── 4a. wasmos-compose: satisfier ⇔ runtime → step1 ────────────────────────
STEP1="$TARGET/wasi-nn-litert-static-xnnpack-step1.wasm"
# plan-v1 (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package "cognition:wasi-nn-litert-static-xnnpack-step1@0.1.0" \
    --smoke "$SATISFIER" \
    --plug runtime="$RUNTIME" \
    --output "$STEP1"

# Sanity-check: step1 must have no host:litert-runtime import.
if wasm-tools component wit "$STEP1" | grep -qE '^\s*import host:litert-runtime'; then
    echo "error: step1 still imports host:litert-runtime — plan-v1 did not fuse" >&2
    wasm-tools component wit "$STEP1" | grep '^  import'
    exit 1
fi

# ── 4b. wasmos-compose: smoke ⇔ step1 → composed ───────────────────────────
COMPOSED="$TARGET/wasi-nn-litert-static-xnnpack-composed.wasm"
plan_compose_pair \
    --package "cognition:wasi-nn-litert-static-xnnpack@0.1.0" \
    --smoke "$SMOKE" \
    --plug provider="$STEP1" \
    --output "$COMPOSED"
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 5. Validate the composed artifact (XNNPACK fp16 opcode check) ────
#
# Phase 5.1: the whole point is that the XNNPACK-linked component
# validates under wasm-tools 1.254 (which rejected the Phase 4.5
# XNNPACK build's fp16-SIMD opcode 0xfd 0x13f). Fail loudly if
# validation regressed.
echo "==> wasm-tools validate (Phase 5.1 opcode gate)"
if ! wasm-tools validate "$COMPOSED" >/dev/null 2>&1; then
    echo "error: composed artifact fails wasm-tools validation" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
fi

# ── 6. Verify remaining imports (wasi:* only) ────────────────────────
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
echo "  bash scripts/bench-wasi-nn-litert-static-xnnpack.sh"
echo
echo "or invoke directly with wasmtime:"
echo "  wasmtime run --env LITERT_DELEGATE=xnnpack \\"
echo "    --dir \$HOME/git/cognition-models/mobilenet-v2-litert::/models \\"
echo "    $COMPOSED \\"
echo "    /models/mobilenet_v2_1.0_224.tflite \\"
echo "    /models/mobilenet_v2_1.0_224_sample.bin \\"
echo "    gpu"
