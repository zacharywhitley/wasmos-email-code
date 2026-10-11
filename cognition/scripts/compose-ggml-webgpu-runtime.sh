#!/usr/bin/env bash
# Compose the ggml-webgpu (llama.cpp + WebGPU backend) runner into an
# adopt-mode artifact runnable through wasmos-browser.  Sibling of
# scripts/compose-executorch-mobilenet-webgpu-runtime.sh — same shape,
# different workload (libllama linked into wasi-sdk-built wasm driving
# ggml-webgpu.cpp via the shim's browser:webgpu@0.9.0 imports).
#
# Baseline: cognition@d8ac14f3 — spike-d1-full.sh produces
# `/tmp/wgpu_smoke_full/wasm/ggml-webgpu.component.wasm` which loads a
# real GGUF via WASI preopens and runs generate end-to-end (12MB,
# `backend.run-llm-generate('hello')` → " world in c++").
#
# This script wraps that same core-wasm output with the wasmos-browser
# adopt-lane plumbing (plan-v1 compose + wasmcm-transpile) so the
# same generate loop runs in a browser tab.
#
# End-state: `web/public/runtime/ggml-webgpu.runtime.wasm` +
# `web/public/runtime/ggml-webgpu.runtime.transpiled.wasm` — consumable
# by web/src/runtime/ggml-webgpu-lane.js's router.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip2/release

# Path D spike output — produced by the shim's build script.  The
# component embedded here targets the `ggml-webgpu-component` world
# from crates/cognition-webgpu-c-shim/wit/world.wit.
SPIKE_OUT="${SPIKE_OUT:-/tmp/wgpu_smoke_full/wasm}"
CORE_WASM="$SPIKE_OUT/ggml-webgpu.wasm"                    # pre-embed core
EMBEDDED_INPUT="$SPIKE_OUT/ggml-webgpu.embedded.wasm"
COMPONENT_INPUT="$SPIKE_OUT/ggml-webgpu.component.wasm"

# wasm-cm lives inside the wasmos monorepo as of the wac-fork
# retirement (2026-09-14) — the standalone ~/git/wasm-cm/ checkout
# is archived per memory `wac_fork_retired`.  Fall back to the
# standalone path if the caller sets WASM_CM_ROOT explicitly for a
# non-monorepo checkout.
WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasmos/wasm-cm}"
WASMCM_TRANSPILE="${WASMCM_TRANSPILE:-$WASM_CM_ROOT/target/release/wasmcm-transpile}"
DEPLOYED_RUNTIME_GUEST="web/public/runtime/wasmcm_runtime_guest.wasm"
RUNTIME_GUEST_RAW="${RUNTIME_GUEST_RAW:-$DEPLOYED_RUNTIME_GUEST}"

skip() { echo "SKIP compose-ggml-webgpu-runtime: $1" >&2; exit 0; }

[ -f "$COMPONENT_INPUT" ]     || skip "core component missing: $COMPONENT_INPUT (run crates/cognition-webgpu-c-shim/scripts/spike-d1-full.sh)"
[ -f "$RUNTIME_GUEST_RAW" ]   || skip "runtime-guest missing: $RUNTIME_GUEST_RAW"
[ -x "$WASMCM_TRANSPILE" ]    || skip "wasmcm-transpile missing: $WASMCM_TRANSPILE"

mkdir -p "$TARGET"

# The spike-d1-full.sh output at COMPONENT_INPUT is already a
# component-model wasm (spike step 5 ran wasm-tools component new).
# We consume it as-is.
COMPONENT="$COMPONENT_INPUT"

echo "==> component imports:" >&2
wasm-tools component wit "$COMPONENT" | grep -E "^\s*(import|export)" >&2 || true

WASI_STACK="$TARGET/wasi_stack.wasm"
[ -f "$WASI_STACK" ] || skip "wasi_stack.wasm missing (run scripts/compose-runtime.sh once first)"

TERMINAL_SHIM="$TARGET/terminal_null_shim.wasm"
if [ ! -f "$TERMINAL_SHIM" ] || ! wasm-tools print "$TERMINAL_SHIM" 2>/dev/null | head -1 | grep -q "^(component"; then
    echo "==> cargo component build (terminal-null-shim)" >&2
    componentize_crate terminal-null-shim
fi

INTERMEDIATE="$TARGET/ggml-webgpu.pre-terminals.wasm"
ADOPT="$TARGET/ggml-webgpu.runtime.wasm"

# plan-v1 compose (tasks #1164 + #1171)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:ggml-webgpu-runtime@0.1.0 \
    --smoke "$COMPONENT" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"

echo "==> outer imports:" >&2
wasm-tools component wit "$ADOPT" | grep -E "^\s*import" >&2 || true

TRANSPILED="$TARGET/ggml-webgpu.runtime.transpiled.wasm"
echo "==> wasmcm-transpile" >&2
"$WASMCM_TRANSPILE" "$ADOPT" "$TRANSPILED" --runtime-guest "$RUNTIME_GUEST_RAW"

PUBLIC_RUNTIME="web/public/runtime"
mkdir -p "$PUBLIC_RUNTIME"
cp -f "$ADOPT" "$PUBLIC_RUNTIME/ggml-webgpu.runtime.wasm"
cp -f "$TRANSPILED" "$PUBLIC_RUNTIME/ggml-webgpu.runtime.transpiled.wasm"

echo "    published $PUBLIC_RUNTIME/ggml-webgpu.runtime.wasm ($(du -h "$PUBLIC_RUNTIME/ggml-webgpu.runtime.wasm" | cut -f1))" >&2
echo "    published $PUBLIC_RUNTIME/ggml-webgpu.runtime.transpiled.wasm ($(du -h "$PUBLIC_RUNTIME/ggml-webgpu.runtime.transpiled.wasm" | cut -f1))" >&2
echo "done." >&2

# Regenerate the NAMES slot-table if wire order shifted.  Non-fatal
# on failure — the table only needs to move when we compose a
# structurally-different artifact.
if command -v node >/dev/null; then
    echo "==> regenerating ggml-webgpu-names.js from composed artifact" >&2
    node web/scripts/extract-ggml-webgpu-names.mjs "$COMPONENT" \
        > web/src/runtime/ggml-webgpu-names.js \
        || echo "warn: NAMES regen failed — inspect manually" >&2
fi
