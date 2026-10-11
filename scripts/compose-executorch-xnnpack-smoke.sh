#!/usr/bin/env bash
# Compose peer's ExecuTorch XNNPACK MobileNetV2 smoke through the wasmos
# adopt pipeline. Sibling of scripts/compose-executorch-webgpu-smoke.sh —
# the XNNPACK lane doesn't need browser:webgpu (all inference runs on
# CPU via XNNPACK's SIMD wasm kernels).
#
# Input: peer's smoke.wasm at
#   $EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-xnnpack/build/smoke.wasm
# built by ~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/
# run-smoke-xnnpack.sh (see that script's header for the compile recipe).
# Already a component (wasi:*@0.2.6 imports); we just plug the wasi-rs
# shim stack + terminal-null-shim + transpile.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
EXECUTORCH_WASM_ROOT="${EXECUTORCH_WASM_ROOT:-$HOME/git/executorch-wasm}"
SMOKE_COMPONENT="$EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-xnnpack/build/smoke.wasm"
SMOKE_PTE="$EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-xnnpack/mobilenet_v2.pte"

WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
WASMCM_TRANSPILE="${WASMCM_TRANSPILE:-$WASM_CM_ROOT/target/release/wasmcm-transpile}"
DEPLOYED_RUNTIME_GUEST="web/public/runtime/wasmcm_runtime_guest.wasm"
RUNTIME_GUEST_RAW="${RUNTIME_GUEST_RAW:-$DEPLOYED_RUNTIME_GUEST}"

skip() { echo "SKIP compose-executorch-xnnpack-smoke: $1" >&2; exit 0; }

[ -f "$SMOKE_COMPONENT" ] || skip "smoke.wasm missing: $SMOKE_COMPONENT (build with peer's run-smoke-xnnpack.sh)"
[ -f "$SMOKE_PTE" ]       || skip "mobilenet_v2.pte missing: $SMOKE_PTE"
[ -f "$RUNTIME_GUEST_RAW" ] || skip "runtime-guest missing: $RUNTIME_GUEST_RAW (cd web && npm run runtime:copy-assets)"
[ -x "$WASMCM_TRANSPILE" ] || skip "wasmcm-transpile missing: $WASMCM_TRANSPILE"

mkdir -p "$TARGET"

WASI_STACK="$TARGET/wasi_stack.wasm"
[ -f "$WASI_STACK" ] || skip "wasi_stack.wasm missing: $WASI_STACK (run scripts/compose-adopt.sh once first)"

TERMINAL_SHIM="$TARGET/terminal_null_shim.wasm"
if [ ! -f "$TERMINAL_SHIM" ]; then
  echo "==> cargo component build (terminal-null-shim)" >&2
  componentize_crate terminal-null-shim
fi
[ -f "$TERMINAL_SHIM" ] || skip "terminal-null-shim wasm missing: $TERMINAL_SHIM"

ADOPT="$TARGET/xnnpack-executorch.runtime.wasm"

# plan-v1 compose (task #1164 Category B) — replaces the two
# sequential wac plug steps (smoke + wasi_stack, then + terminal-null-shim)
# with one submit-plan invocation. cognitionc's spread expansion
# matches interface names ignoring the @<version> suffix
# (task #1171 landed 2026-09-11), so smoke.wasm's wasi:*@0.2.6
# imports get plugged by wasi_stack's wasi:*@0.2.3 exports —
# matching wac plug's silent version-bridging behavior.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:executorch-xnnpack-smoke@0.1.0 \
    --smoke "$SMOKE_COMPONENT" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"

echo "==> outer imports:" >&2
wasm-tools component wit "$ADOPT" | grep -E "^  import" >&2 || true

TRANSPILED="$TARGET/xnnpack-executorch.runtime.transpiled.wasm"
echo "==> wasmcm-transpile" >&2
"$WASMCM_TRANSPILE" "$ADOPT" "$TRANSPILED" --runtime-guest "$RUNTIME_GUEST_RAW"

PUBLIC_ADOPT="web/public/adopt"
PUBLIC_EXEC="web/public/executorch"
mkdir -p "$PUBLIC_ADOPT" "$PUBLIC_EXEC"
cp -f "$ADOPT" "$PUBLIC_ADOPT/xnnpack-executorch.runtime.wasm"
cp -f "$TRANSPILED" "$PUBLIC_ADOPT/xnnpack-executorch.runtime.transpiled.wasm"
cp -f "$SMOKE_PTE" "$PUBLIC_EXEC/mobilenet_v2_xnnpack.pte"

echo "    published $PUBLIC_ADOPT/xnnpack-executorch.runtime.wasm ($(du -h "$PUBLIC_ADOPT/xnnpack-executorch.runtime.wasm" | cut -f1))" >&2
echo "    published $PUBLIC_ADOPT/xnnpack-executorch.runtime.transpiled.wasm ($(du -h "$PUBLIC_ADOPT/xnnpack-executorch.runtime.transpiled.wasm" | cut -f1))" >&2
echo "    published $PUBLIC_EXEC/mobilenet_v2_xnnpack.pte ($(du -h "$PUBLIC_EXEC/mobilenet_v2_xnnpack.pte" | cut -f1))" >&2
echo "done." >&2
